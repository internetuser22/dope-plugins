Lists of the few names the plugin uses from macOS's own libraries, so that `packaging/build-mac.sh` can link it on
Linux without Apple's SDK. Written by hand from what the linker asked for; nothing here is Apple's. A missing name
stops the build with "undefined symbol": add it to the library it belongs to.
