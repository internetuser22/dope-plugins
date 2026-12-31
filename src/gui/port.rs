//! A panel's window onto the plugin's parameters: all of them, or one module's share of a chain.

use crate::params::Def;
use crate::rack::Module;
use crate::shared::{Edit, Shared};
use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct Port {
    shared: Arc<Shared>,
    /// Where each of the panel's parameters is.
    place: Rc<dyn Fn(usize) -> usize>,
    pub defs: &'static [Def],
    notify: Rc<dyn Fn()>,
}

impl Deref for Port {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.shared
    }
}

impl Port {
    pub fn new(shared: Arc<Shared>, notify: Rc<dyn Fn()>) -> Self {
        Self { defs: shared.defs, shared, place: Rc::new(|i| i), notify }
    }
    /// One module's parameters within the chain.
    pub fn part(&self, m: Module) -> Self {
        Self { defs: m.all_defs(), place: Rc::new(move |i| m.chain_index(i)), ..self.clone() }
    }
    pub fn get(&self, i: usize) -> f64 {
        self.shared.get((self.place)(i))
    }
    pub fn plain(&self, i: usize) -> f64 {
        self.shared.plain((self.place)(i))
    }
    pub fn on(&self, i: usize) -> bool {
        self.get(i) > 0.5
    }
    pub fn begin(&self, i: usize) {
        self.shared.edits.push(Edit::Begin(((self.place)(i)) as u32));
    }
    pub fn set(&self, i: usize, host: f64) {
        let v = self.defs[i].sanitize(host);
        if v != self.get(i) {
            self.shared.set((self.place)(i), v);
            self.shared.edits.push(Edit::Value(((self.place)(i)) as u32, v));
        }
    }
    pub fn end(&self, i: usize) {
        self.shared.edits.push(Edit::End(((self.place)(i)) as u32));
        (self.notify)();
    }
    pub fn set_once(&self, i: usize, host: f64) {
        self.begin(i);
        self.set(i, host);
        self.end(i);
    }
    pub fn tell_host(&self) {
        (self.notify)();
    }
    /// Forget telemetry from before this panel was showing.
    pub fn drain(&self) {
        while self.shared.columns.pop().is_some() {}
        while self.shared.scope.pop().is_some() {}
    }
}
