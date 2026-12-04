//! The app's own UI sets a runtime made for the app serves, as their gates
//! add them (`ui_set!`, `ui_set_part!`): a set whole, or a set registered
//! in parts (`#[native_module]`) part by part, before the page
//! starts the app or after, when code loaded on demand brings a part.
//! Nothing here needs the browser: `tests/text` builds it on the host.

use nsh_core::element::Registry;

/// The app's sets, in the order their first gate ran.
pub(crate) struct AppSets {
    sets: Vec<AppSet>,
}

/// One of [`AppSets`].
enum AppSet {
    /// Added whole.
    Whole(Registry),
    /// Registered in parts: those added so far, and the set they make,
    /// once made (the app started). Until then the parts are in the order
    /// the set declares them; those added after go last.
    Parts {
        specifier: &'static str,
        parts: Vec<GatedPart>,
        made: Option<Registry>,
    },
}

/// A part of a set its gate added.
struct GatedPart {
    /// Its place among the set's parts.
    index: u32,
    name: &'static str,
    register: fn(&mut Registry),
}

impl AppSet {
    fn specifier(&self) -> Option<&'static str> {
        match self {
            AppSet::Whole(set) => set.specifier(),
            AppSet::Parts { specifier, .. } => Some(specifier),
        }
    }
}

impl AppSets {
    /// None yet.
    pub(crate) const fn new() -> AppSets {
        AppSets { sets: Vec::new() }
    }

    /// Adds `set` whole. A set added again (its specifier) replaces
    /// nothing: the first stays. No set is added both whole and in parts
    /// ([`AppSets::add_part`]): `nsh` gives a set one gate or a gate per
    /// part, never both.
    pub(crate) fn add(&mut self, set: Registry) {
        match self.sets.iter().find(|s| s.specifier() == set.specifier()) {
            Some(other) => debug_assert!(
                matches!(other, AppSet::Whole(_)),
                "the UI set {:?} is added whole and in parts",
                set.specifier()
            ),
            None => self.sets.push(AppSet::Whole(set)),
        }
    }

    /// Adds part `part` of the set imported as `specifier`, the set's
    /// `index`th: `register` registers it into that set. Before the set is
    /// made (the app starts), the parts added make it up in the set's
    /// order, whichever order their gates ran in, as native runners
    /// register them. Returns whether it was new: a part added again
    /// registers nothing.
    ///
    /// A part added after (a side module's gate, once the app runs)
    /// registers into the set made, last: the set keeps what it had, so a
    /// core extended with it runs only the new part's setups
    /// (`Core::extend_components`), not again those it ran. Only what a
    /// later part sets over an earlier one (a GPU renderer of the same
    /// name, tokens) could differ from the set's order, and a running core
    /// keeps its tokens anyway.
    pub(crate) fn add_part(
        &mut self,
        specifier: &'static str,
        part: &'static str,
        index: u32,
        register: fn(&mut Registry),
    ) -> bool {
        let at = match self
            .sets
            .iter()
            .position(|s| s.specifier() == Some(specifier))
        {
            Some(at) => at,
            None => {
                self.sets.push(AppSet::Parts {
                    specifier,
                    parts: Vec::new(),
                    made: None,
                });
                self.sets.len() - 1
            }
        };
        debug_assert!(
            matches!(self.sets[at], AppSet::Parts { .. }),
            "the UI set {specifier:?} is added whole and in parts"
        );
        let AppSet::Parts { parts, made, .. } = &mut self.sets[at] else {
            // A set added whole has every part.
            return false;
        };
        if parts.iter().any(|p| p.name == part) {
            return false;
        }
        let gated = GatedPart {
            index,
            name: part,
            register,
        };
        match made {
            Some(set) => {
                register(set);
                parts.push(gated);
            }
            None => {
                let place = parts.partition_point(|p| p.index <= index);
                parts.insert(place, gated);
            }
        }
        true
    }

    /// The sets as they are now. A set of parts is made the first time,
    /// and grows from then on ([`AppSets::add_part`]).
    pub(crate) fn sets(&mut self) -> Vec<Registry> {
        self.sets
            .iter_mut()
            .map(|set| match set {
                AppSet::Whole(set) => set.clone(),
                AppSet::Parts {
                    specifier,
                    parts,
                    made,
                } => made
                    .get_or_insert_with(|| {
                        let mut set = Registry::ui_set(specifier);
                        for part in parts.iter() {
                            (part.register)(&mut set);
                        }
                        set
                    })
                    .clone(),
            })
            .collect()
    }
}
