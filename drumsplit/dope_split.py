#!/usr/bin/env python3
"""Split a drum stem into kick, snare, toms, hi-hat, ride and crash.

Every piece is written at the source's length and sample rate, so it lines up in a DAW. A
"rest" file holds whatever the model assigned to no piece: all files together sum to the input.
Needs PyTorch, NumPy and FFmpeg, plus the MDX23C DrumSep checkpoint (not included).
"""

import argparse
import json
import os
import struct
import subprocess
import sys
from pathlib import Path

MODEL_NAME = "MDX23C-DrumSep-aufr33-jarredou.ckpt"
MODEL_DIR = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share") / "dope/models"
PIECES = ["kick", "snare", "toms", "hihat", "ride", "crash"]
RATE = 44100
CHUNK = 130560


def fail(message):
    sys.exit(f"dope-split: {message}")


try:
    import numpy as np
    import torch
    from torch import nn
except ImportError as e:
    fail(f"{e.name} is missing for {sys.executable}.\n"
         "Install torch and numpy there, or point DOPE_PYTHON at a Python that has them.")


# TFC-TDF v3 (MDX23C) network, laid out to match the published checkpoint.
# Architecture by KUIELab; see THIRD-PARTY.txt.
def norm(c):
    return nn.InstanceNorm2d(c, affine=True)


class Block(nn.Module):
    def __init__(self, in_c, c, f):
        super().__init__()
        act = nn.GELU()
        self.tfc1 = nn.Sequential(norm(in_c), act, nn.Conv2d(in_c, c, 3, 1, 1, bias=False))
        self.tdf = nn.Sequential(norm(c), act, nn.Linear(f, f // 4, bias=False),
                                 norm(c), act, nn.Linear(f // 4, f, bias=False))
        self.tfc2 = nn.Sequential(norm(c), act, nn.Conv2d(c, c, 3, 1, 1, bias=False))
        self.shortcut = nn.Conv2d(in_c, c, 1, bias=False)

    def forward(self, x):
        y = self.tfc1(x)
        return self.tfc2(y + self.tdf(y)) + self.shortcut(x)


class Blocks(nn.Module):
    def __init__(self, in_c, c, f):
        super().__init__()
        self.blocks = nn.ModuleList([Block(in_c, c, f), Block(c, c, f)])

    def forward(self, x):
        for b in self.blocks:
            x = b(x)
        return x


class Scale(nn.Module):
    def __init__(self, conv, in_c, out_c):
        super().__init__()
        self.conv = nn.Sequential(norm(in_c), nn.GELU(), conv(in_c, out_c, 2, 2, bias=False))

    def forward(self, x):
        return self.conv(x)


class DrumSep(nn.Module):
    BANDS, BINS, FFT, HOP = 4, 1024, 2048, 512

    def __init__(self):
        super().__init__()
        c, f, dim = 128, self.BINS // self.BANDS, self.BANDS * 4
        self.register_buffer("window", torch.hann_window(self.FFT), persistent=False)
        self.first_conv = nn.Conv2d(dim, c, 1, bias=False)
        self.encoder_blocks, self.decoder_blocks = nn.ModuleList(), nn.ModuleList()
        for _ in range(5):
            self.encoder_blocks.append(nn.ModuleDict(
                {"tfc_tdf": Blocks(c, c, f), "downscale": Scale(nn.Conv2d, c, c + 128)}))
            c, f = c + 128, f // 2
        self.bottleneck_block = Blocks(c, c, f)
        for _ in range(5):
            c, f = c - 128, f * 2
            self.decoder_blocks.append(nn.ModuleDict(
                {"upscale": Scale(nn.ConvTranspose2d, c + 128, c), "tfc_tdf": Blocks(2 * c, c, f)}))
        self.final_conv = nn.Sequential(nn.Conv2d(c + dim, c, 1, bias=False), nn.GELU(),
                                        nn.Conv2d(c, len(PIECES) * dim, 1, bias=False))

    def forward(self, x):  # (batch, 2, time) -> (batch, piece, 2, time)
        b, _, t = x.shape
        s = torch.view_as_real(torch.stft(x.reshape(-1, t), self.FFT, self.HOP, window=self.window,
                                          return_complex=True))
        frames = s.shape[2]
        s = s.permute(0, 3, 1, 2).reshape(b, 4, -1, frames)[:, :, :self.BINS]
        mix = s.reshape(b, 4 * self.BANDS, -1, frames)
        first = self.first_conv(mix)
        y, skips = first.transpose(-1, -2), []
        for e in self.encoder_blocks:
            y = e["tfc_tdf"](y)
            skips.append(y)
            y = e["downscale"](y)
        y = self.bottleneck_block(y)
        for d in self.decoder_blocks:
            y = d["tfc_tdf"](torch.cat([d["upscale"](y), skips.pop()], 1))
        y = self.final_conv(torch.cat([mix, y.transpose(-1, -2) * first], 1))
        y = y.reshape(b * len(PIECES) * 2, 2, self.BINS, frames).float()
        y = nn.functional.pad(y, (0, 0, 0, self.FFT // 2 + 1 - self.BINS)).permute(0, 2, 3, 1)
        y = torch.istft(torch.view_as_complex(y.contiguous()), self.FFT, self.HOP, window=self.window, length=t)
        return y.reshape(b, len(PIECES), 2, t)


def load(path, device):
    state = torch.load(path, map_location="cpu", weights_only=True)  # never runs pickled code
    state = state.get("state_dict", state) if isinstance(state, dict) else state
    net = DrumSep()
    try:
        net.load_state_dict(state)
    except (RuntimeError, TypeError) as e:
        fail(f"{path} is not the 6-piece MDX23C DrumSep checkpoint: {str(e)[:300]}")
    return net.eval().to(device)


def separate(net, audio, device, overlap, progress):
    """Overlap-add with a Hann window. audio: (2, time) -> (piece, 2, time)."""
    step = CHUNK // overlap
    n = audio.shape[1]
    pad = CHUNK - step
    total = -(-(n + pad) // step) * step + pad
    padded = torch.zeros(2, total)
    padded[:, pad:pad + n] = audio
    window = torch.hann_window(CHUNK) + 1e-4
    out, weight = torch.zeros(len(PIECES), 2, total), torch.zeros(total)
    starts = range(0, total - CHUNK + 1, step)
    with torch.inference_mode(), torch.autocast(device.type, enabled=device.type == "cuda"):
        for k, s in enumerate(starts):
            chunk = padded[:, s:s + CHUNK]
            if chunk.abs().max() > 1e-5:
                out[..., s:s + CHUNK] += net(chunk[None].to(device))[0].float().cpu() * window
            weight[s:s + CHUNK] += window
            progress((k + 1) / len(starts))
    return (out / weight)[..., pad:pad + n]


def ffmpeg(args, data=None):
    r = subprocess.run(["ffmpeg", "-v", "error", "-nostdin", *args] if data is None else ["ffmpeg", "-v", "error", *args],
                       input=data, capture_output=True)
    if r.returncode:
        fail(f"ffmpeg: {r.stderr.decode(errors='replace').strip()}")
    return r.stdout


def decode(path, rate):
    raw = ffmpeg(["-i", str(path), "-map", "0:a:0", "-ac", "2", "-ar", str(rate), "-f", "f32le", "-"])
    return np.frombuffer(raw, "<f4").reshape(-1, 2).T.copy()


def resample(audio, rate_in, rate_out, length):
    if rate_in != rate_out:
        raw = ffmpeg(["-f", "f32le", "-ar", str(rate_in), "-ac", "2", "-i", "-", "-ar", str(rate_out), "-f", "f32le", "-"],
                     audio.T.astype("<f4").tobytes())
        audio = np.frombuffer(raw, "<f4").reshape(-1, 2).T
    out = np.zeros((2, length), "<f4")
    n = min(length, audio.shape[1])
    out[:, :n] = audio[:, :n]
    return out


def write_wav(path, audio, rate):
    data = audio.T.astype("<f4").tobytes()
    head = struct.pack("<4sI4s4sIHHIIHHH4sII4sI", b"RIFF", 50 + len(data), b"WAVE", b"fmt ", 18, 3, 2, rate,
                       rate * 8, 8, 32, 0, b"fact", 4, audio.shape[1], b"data", len(data))
    # Whole files only: stopping half-way must not leave a damaged piece behind.
    part = path.with_name(path.name + ".part")
    part.write_bytes(head + data)
    part.replace(path)


def main():
    ap = argparse.ArgumentParser(prog="dope-split", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("input", type=Path, help="a drum stem, in any format FFmpeg reads")
    ap.add_argument("-o", "--output", type=Path, help="output folder (default: '<input> pieces' beside the input)")
    ap.add_argument("--model", type=Path, default=os.environ.get("DOPE_DRUMSEP_MODEL") or MODEL_DIR / MODEL_NAME)
    ap.add_argument("--overlap", type=int, default=4, choices=range(2, 17), metavar="2-16",
                    help="more is smoother and slower (default 4)")
    ap.add_argument("--device", help="cuda or cpu (default: cuda when available)")
    ap.add_argument("--progress-lines", action="store_true", help="print progress as lines, for other programs")
    ap.add_argument("--force", action="store_true", help="replace existing output files")
    a = ap.parse_args()

    if not a.input.is_file():
        fail(f"no such file: {a.input}")
    if not Path(a.model).is_file():
        fail(f"model not found: {a.model}\nDownload {MODEL_NAME} and put it there, or pass --model.")
    folder = a.output or a.input.with_name(a.input.stem + " pieces")
    paths = {p: folder / f"{a.input.stem} - {p}.wav" for p in [*PIECES, "rest"]}
    taken = [p for p in paths.values() if p.exists()]
    if taken and not a.force:
        fail(f"{taken[0]} already exists (use --force to replace)")

    try:
        probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=sample_rate",
                                "-of", "json", str(a.input)], capture_output=True)
        rate = int(json.loads(probe.stdout or b"{}")["streams"][0]["sample_rate"])
    except FileNotFoundError:
        fail("FFmpeg is not installed")
    except (KeyError, IndexError, ValueError):
        fail(f"no audio found in {a.input}")

    original = decode(a.input, rate)
    if not original.shape[1]:
        fail("the input is empty")
    audio = original if rate == RATE else decode(a.input, RATE)
    device = torch.device(a.device or ("cuda" if torch.cuda.is_available() else "cpu"))
    print(f"Splitting {a.input.name} ({original.shape[1] / rate:.1f} s) on {device}", file=sys.stderr)

    def progress(f):
        if a.progress_lines:
            print(f"progress {f:.3f}", file=sys.stderr, flush=True)
        elif sys.stderr.isatty():
            print(f"\r{f:4.0%}", end="" if f < 1 else "\n", file=sys.stderr, flush=True)

    pieces = separate(load(a.model, device), torch.from_numpy(audio), device, a.overlap, progress).numpy()
    if not np.isfinite(pieces).all():
        fail("the model produced invalid audio; try --device cpu")
    folder.mkdir(parents=True, exist_ok=True)
    rest = original.astype("f8")
    for name, piece in zip(PIECES, pieces):
        piece = resample(piece, RATE, rate, original.shape[1])
        rest -= piece
        write_wav(paths[name], piece, rate)
    write_wav(paths["rest"], rest, rate)
    print("\n".join(str(p) for p in paths.values()))


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
    except torch.OutOfMemoryError:
        fail("not enough graphics memory; close other programs or use --device cpu")
    except OSError as e:
        fail(str(e))
