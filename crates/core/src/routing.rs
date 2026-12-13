//! The routing table: which upstreams serve which model for which client
//! protocol, as seen by a caller limited to some upstream groups.
//!
//! - [`Access`] is what a caller may use: every upstream, or the upstreams
//!   of some groups.
//! - A [`Table`] is built once per snapshot from every routable upstream,
//!   keyed by (protocol, model). The view for unrestricted callers is built
//!   up front; views for group-scoped callers on first use, then cached
//!   until the next snapshot. They are keyed by group set, which comes
//!   from API key configuration, never from request input, so the cache
//!   stays small.
//! - Filtering by access happens before tiering: a caller's best tier is
//!   the best it may use, not one it cannot.
//! - An upstream's priority and weight belong to its place in each group
//!   ([`Place`]): one upstream can be at the first level in one group and
//!   a later level in another. A model may have its own order in a group, replacing the
//!   group's for it ([`Routable::place`]); an upstream of the group serving
//!   it without a place there goes last ([`UNORDERED`]). A caller reaching
//!   an upstream through several groups sees it at its best place among
//!   them; an unrestricted caller (no API keys configured) at its best
//!   place in any group, or at the default place when it is in none.
//! - [`View::targets`] lists the upstreams for one request: same protocol
//!   first (byte-for-byte relay), then upstreams of other protocols the
//!   request can be converted to, most faithful first. An upstream appears
//!   once, under its first route.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, RwLock};

use fastllm_protocol::relay::Protocol;

use crate::schedule::{Candidates, Load, Place, Schedulable, fallback_order};

/// The weight an upstream joins a level with: the console's "standard"
/// tier, between light (1) and main (4); see migration 0038.
pub const STANDARD_WEIGHT: u32 = 2;

/// Where an upstream in no group sits for an unrestricted caller.
pub const DEFAULT_PLACE: Place = Place {
    priority: 0,
    weight: STANDARD_WEIGHT,
};

/// Where an upstream sits for a model that has its own order in a group
/// but no place for the upstream: after every upstream that has one, so a
/// upstream added later takes none of the model's traffic until someone
/// orders it.
pub const UNORDERED: Place = Place {
    priority: i64::MIN,
    weight: STANDARD_WEIGHT,
};

/// What routing needs to know about an upstream, on top of scheduling.
pub trait Routable: Schedulable {
    /// Groups the upstream belongs to, ascending by id, each with its
    /// place in the group's order.
    fn groups(&self) -> &[(i64, Place)];
    /// Its place for `model` in each of its groups, ascending by id: the
    /// group's place unless the model has its own order there.
    fn places(&self, model: &str) -> std::borrow::Cow<'_, [(i64, Place)]> {
        let _ = model;
        std::borrow::Cow::Borrowed(self.groups())
    }
    /// Accepts requests converted from another protocol.
    fn allows_conversion(&self) -> bool;
}

/// Which upstreams a caller may be routed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    All,
    /// Upstreams in any of these groups (ascending ids). Empty: none.
    Groups(Arc<[i64]>),
}

impl Access {
    /// Where an upstream in `groups` sits for this caller: its best place
    /// among the groups the caller may use, or `None` when it may use
    /// none of them.
    #[must_use]
    pub fn place(&self, groups: &[(i64, Place)]) -> Option<Place> {
        match self {
            Self::All => Some(Place::best(groups.iter().map(|(_, p)| *p)).unwrap_or(DEFAULT_PLACE)),
            Self::Groups(gs) => Place::best(
                groups
                    .iter()
                    .filter(|(g, _)| gs.binary_search(g).is_ok())
                    .map(|(_, p)| *p),
            ),
        }
    }

    /// Whether an upstream in `groups` is allowed.
    #[must_use]
    pub fn allows(&self, groups: &[(i64, Place)]) -> bool {
        self.place(groups).is_some()
    }
}

/// Candidates per (client protocol, model) for one [`Access`].
#[derive(Debug)]
pub struct View<C> {
    pub by_model: HashMap<(Protocol, String), Candidates<C>>,
    /// Same as `by_model`, restricted to upstreams that accept requests
    /// converted from another protocol.
    pub convertible: HashMap<(Protocol, String), Candidates<C>>,
}

impl<C: Routable> View<C> {
    fn build(grouped: &HashMap<(Protocol, String), Vec<Arc<C>>>, access: &Access) -> Self {
        let mut by_model = HashMap::new();
        let mut convertible = HashMap::new();
        for (k, chs) in grouped {
            let allowed: Vec<_> = chs
                .iter()
                .filter_map(|c| access.place(&c.places(&k.1)).map(|p| (c.clone(), p)))
                .collect();
            let conv: Vec<_> = allowed
                .iter()
                .filter(|(c, _)| c.allows_conversion())
                .cloned()
                .collect();
            if !conv.is_empty() {
                convertible.insert(k.clone(), Candidates::new(conv));
            }
            if !allowed.is_empty() {
                by_model.insert(k.clone(), Candidates::new(allowed));
            }
        }
        Self {
            by_model,
            convertible,
        }
    }

    /// The upstreams for a request in `protocol` for `model`, in failover
    /// order, each with the protocol to speak to it. Empty when the model
    /// is not served (or not to this caller).
    #[must_use]
    pub fn targets(
        &self,
        protocol: Protocol,
        model: &str,
        roll: u64,
        load: &dyn Fn(&C) -> Load,
    ) -> Vec<(Arc<C>, Protocol)> {
        let mut seen: HashSet<*const C> = HashSet::new();
        let mut targets: Vec<(Arc<C>, Protocol)> = Vec::new();
        let mut add = |cands: Option<&Candidates<C>>, wire: Protocol| {
            for ch in cands.into_iter().flat_map(|c| c.in_order(roll, load)) {
                if seen.insert(Arc::as_ptr(ch)) {
                    targets.push((ch.clone(), wire));
                }
            }
        };
        add(self.by_model.get(&(protocol, model.to_owned())), protocol);
        for &p in fallback_order(protocol) {
            add(self.convertible.get(&(p, model.to_owned())), p);
        }
        targets
    }

    /// Models a client speaking `protocol` can use, sorted: exactly those
    /// [`View::targets`] finds upstreams for, directly or by conversion.
    #[must_use]
    pub fn models(&self, protocol: Protocol) -> Vec<String> {
        let direct = self
            .by_model
            .keys()
            .filter(|(p, _)| *p == protocol)
            .map(|(_, m)| m);
        let converted = self
            .convertible
            .keys()
            .filter(|(p, _)| fallback_order(protocol).contains(p))
            .map(|(_, m)| m);
        let set: BTreeSet<&String> = direct.chain(converted).collect();
        set.into_iter().cloned().collect()
    }
}

/// Views for group-scoped callers, by group set.
type ScopedViews<C> = RwLock<HashMap<Arc<[i64]>, Arc<View<C>>>>;

/// Every routable upstream per (protocol, model), and the views over it.
#[derive(Debug)]
pub struct Table<C> {
    grouped: HashMap<(Protocol, String), Vec<Arc<C>>>,
    all: Arc<View<C>>,
    scoped: ScopedViews<C>,
}

impl<C> Default for Table<C> {
    fn default() -> Self {
        Self {
            grouped: HashMap::new(),
            all: Arc::new(View {
                by_model: HashMap::new(),
                convertible: HashMap::new(),
            }),
            scoped: RwLock::default(),
        }
    }
}

impl<C: Routable> Table<C> {
    /// A table over `grouped`: the upstreams serving each (protocol, model).
    #[must_use]
    pub fn new(grouped: HashMap<(Protocol, String), Vec<Arc<C>>>) -> Self {
        let all = Arc::new(View::build(&grouped, &Access::All));
        Self {
            grouped,
            all,
            scoped: RwLock::default(),
        }
    }

    /// Every upstream in the table, each once.
    pub fn upstreams(&self) -> impl Iterator<Item = &Arc<C>> {
        let mut seen = HashSet::new();
        self.grouped
            .values()
            .flatten()
            .filter(move |c| seen.insert(Arc::as_ptr(c)))
    }

    /// The view for `access`, building and caching it if needed.
    pub fn view(&self, access: &Access) -> Arc<View<C>> {
        let groups = match access {
            Access::All => return self.all.clone(),
            Access::Groups(g) => g,
        };
        if let Some(v) = self
            .scoped
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(groups)
        {
            return v.clone();
        }
        let built = Arc::new(View::build(&self.grouped, access));
        self.scoped
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(groups.clone())
            .or_insert(built)
            .clone()
    }

    /// How many scoped views are cached.
    #[must_use]
    pub fn cached_views(&self) -> usize {
        self.scoped
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Ch {
        id: i64,
        name: &'static str,
        groups: Vec<(i64, Place)>,
        conversion: bool,
        key: i64,
        /// Per model: its places, when that model has its own order.
        by_model: HashMap<&'static str, Vec<(i64, Place)>>,
    }

    impl Schedulable for Ch {
        fn id(&self) -> i64 {
            self.id
        }
        fn name(&self) -> &str {
            self.name
        }
        fn key_id(&self) -> i64 {
            self.key
        }
    }

    impl Routable for Ch {
        fn groups(&self) -> &[(i64, Place)] {
            &self.groups
        }
        fn places(&self, model: &str) -> std::borrow::Cow<'_, [(i64, Place)]> {
            self.by_model
                .get(model)
                .map_or(std::borrow::Cow::Borrowed(&self.groups[..]), |p| {
                    std::borrow::Cow::Borrowed(&p[..])
                })
        }
        fn allows_conversion(&self) -> bool {
            self.conversion
        }
    }

    /// Upstreams `(name, protocol, priority, groups, conversion)` serving
    /// model `m`, at `priority` in each of their groups.
    fn table(chs: &[(&'static str, Protocol, i64, &[i64], bool)]) -> Table<Ch> {
        let placed: Vec<_> = chs
            .iter()
            .map(|&(name, protocol, priority, groups, conversion)| {
                let at = Place {
                    priority,
                    weight: 1,
                };
                (
                    name,
                    protocol,
                    groups.iter().map(|g| (*g, at)).collect::<Vec<_>>(),
                    conversion,
                )
            })
            .collect();
        table_placed(&placed)
    }

    /// A test upstream: `(name, protocol, [(group, place)], conversion)`.
    type Placed = (&'static str, Protocol, Vec<(i64, Place)>, bool);

    /// Upstreams serving model `m`.
    fn table_placed(chs: &[Placed]) -> Table<Ch> {
        let mut grouped: HashMap<(Protocol, String), Vec<Arc<Ch>>> = HashMap::new();
        for (i, (name, protocol, groups, conversion)) in chs.iter().enumerate() {
            let id = i64::try_from(i).unwrap_or(0);
            grouped
                .entry((*protocol, "m".into()))
                .or_default()
                .push(Arc::new(Ch {
                    id,
                    name,
                    groups: groups.clone(),
                    conversion: *conversion,
                    by_model: HashMap::new(),
                    key: id,
                }));
        }
        Table::new(grouped)
    }

    fn names(t: &Table<Ch>, access: &Access, protocol: Protocol) -> Vec<(&'static str, Protocol)> {
        t.view(access)
            .targets(protocol, "m", 0, &|_| Load::IDLE)
            .into_iter()
            .map(|(c, p)| (c.name, p))
            .collect()
    }

    fn groups(g: &[i64]) -> Access {
        Access::Groups(g.into())
    }

    #[test]
    fn scoped_callers_see_only_their_groups() {
        use Protocol::OpenAiChat as Chat;
        let t = table(&[
            ("a", Chat, 0, &[1], true),
            ("b", Chat, 0, &[1, 2], true),
            ("c", Chat, 0, &[], true),
        ]);
        let sorted = |access: &Access| {
            let mut n: Vec<&str> = names(&t, access, Chat)
                .into_iter()
                .map(|(n, _)| n)
                .collect();
            n.sort_unstable();
            n
        };
        assert_eq!(sorted(&Access::All), ["a", "b", "c"]);
        assert_eq!(sorted(&groups(&[1])), ["a", "b"]);
        assert_eq!(sorted(&groups(&[2])), ["b"]);
        assert!(sorted(&groups(&[])).is_empty(), "no groups: nothing");
    }

    #[test]
    fn access_is_applied_before_tiering() {
        use Protocol::OpenAiChat as Chat;
        // The high-priority upstream is outside the caller's group: the
        // caller falls to the lower tier rather than finding nothing.
        let t = table(&[("high", Chat, 9, &[2], true), ("low", Chat, 1, &[7], true)]);
        assert_eq!(names(&t, &Access::All, Chat)[0].0, "high");
        assert_eq!(names(&t, &groups(&[7]), Chat), [("low", Chat)]);
    }

    #[test]
    fn order_belongs_to_the_group() {
        use Protocol::OpenAiChat as Chat;
        let at = |priority| Place {
            priority,
            weight: 1,
        };
        // `a` leads group 1 and backs up group 2; `b` the other way round.
        let t = table_placed(&[
            ("a", Chat, vec![(1, at(9)), (2, at(1))], true),
            ("b", Chat, vec![(1, at(1)), (2, at(9))], true),
        ]);
        let first = |access: &Access| names(&t, access, Chat)[0].0;
        assert_eq!(first(&groups(&[1])), "a");
        assert_eq!(first(&groups(&[2])), "b");
        // Through both groups each is at its best: one tier of two.
        let both = t.view(&groups(&[1, 2]));
        let all: Vec<_> = both
            .by_model
            .get(&(Chat, "m".into()))
            .unwrap()
            .in_order(0, &|_| Load::IDLE)
            .map(|c| c.name)
            .collect();
        assert_eq!(all.len(), 2);
        // An upstream in no group is at the default place for an
        // unrestricted caller, and reachable by no scoped one.
        let t = table_placed(&[("loose", Chat, vec![], true)]);
        assert_eq!(names(&t, &Access::All, Chat), [("loose", Chat)]);
        assert!(names(&t, &groups(&[1]), Chat).is_empty());
    }

    #[test]
    fn a_model_can_have_its_own_order() {
        use Protocol::OpenAiChat as Chat;
        let at = |priority| Place {
            priority,
            weight: 1,
        };
        // In group 1, `a` leads by default; for `o3`, `b` leads, and `c`
        // (added later, unordered for `o3`) goes after both.
        let ch = |id, name, default: i64, o3: Option<i64>| {
            Arc::new(Ch {
                id,
                name,
                groups: vec![(1, at(default))],
                conversion: true,
                key: id,
                by_model: HashMap::from([("o3", vec![(1, o3.map_or(UNORDERED, at))])]),
            })
        };
        let (a, b, c) = (
            ch(1, "a", 9, Some(1)),
            ch(2, "b", 1, Some(9)),
            ch(3, "c", 9, None),
        );
        let mut grouped: HashMap<(Protocol, String), Vec<Arc<Ch>>> = HashMap::new();
        for m in ["gpt", "o3"] {
            grouped.insert((Chat, m.into()), vec![a.clone(), b.clone(), c.clone()]);
        }
        let t = Table::new(grouped);
        let order = |model: &str| -> Vec<&str> {
            t.view(&groups(&[1]))
                .targets(Chat, model, 0, &|_| Load::IDLE)
                .into_iter()
                .map(|(c, _)| c.name)
                .collect()
        };
        assert_eq!(order("o3"), ["b", "a", "c"]);
        let gpt = order("gpt");
        assert_eq!(
            gpt.last(),
            Some(&"b"),
            "other models keep the group's order"
        );
    }

    #[test]
    fn same_protocol_first_then_conversions_in_order() {
        use Protocol::{Anthropic, Gemini, OpenAiChat, OpenAiResponses};
        let t = table(&[
            ("gemini", Gemini, 9, &[1], true),
            ("claude", Anthropic, 9, &[1], true),
            ("chat", OpenAiChat, 0, &[1], true),
            ("responses", OpenAiResponses, 0, &[1], true),
            ("no-conv", Anthropic, 8, &[1], false),
        ]);
        assert_eq!(
            names(&t, &Access::All, OpenAiChat),
            [
                ("chat", OpenAiChat),
                ("responses", OpenAiResponses),
                ("claude", Anthropic),
                ("gemini", Gemini),
            ],
            "priority only orders within a protocol; no-conversion upstreams never converted"
        );
        assert_eq!(names(&t, &Access::All, Anthropic)[0].0, "claude");
        assert_eq!(names(&t, &Access::All, Anthropic)[1].0, "no-conv");
    }

    #[test]
    fn models_are_those_with_targets() {
        let t = table(&[("claude", Protocol::Anthropic, 0, &[1], true)]);
        assert_eq!(t.view(&Access::All).models(Protocol::OpenAiChat), ["m"]);
        assert!(
            t.view(&groups(&[2]))
                .models(Protocol::OpenAiChat)
                .is_empty()
        );
    }

    #[test]
    fn scoped_views_are_cached_per_group_set() {
        let t = table(&[("a", Protocol::OpenAiChat, 0, &[1], true)]);
        let g = groups(&[1]);
        assert!(Arc::ptr_eq(&t.view(&g), &t.view(&g)));
        assert_eq!(t.cached_views(), 1);
        let _ = t.view(&Access::All);
        assert_eq!(t.cached_views(), 1, "the unrestricted view is not cached");
        assert_eq!(t.upstreams().count(), 1);
    }
}
