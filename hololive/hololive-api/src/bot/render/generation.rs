use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Mutex, PoisonError};

const MAX_TRACKED_WRITTEN_VERSIONS: usize = 4096;
pub(super) const COMMIT_STRIPES: usize = 64;

#[derive(Clone, Copy)]
struct Written {
    generation: u64,
    content_version: i64,
}

struct State<S> {
    seq: u64,
    global: u64,
    scopes: HashMap<S, u64>,
    written: HashMap<String, Written>,
}

impl<S: Eq + Hash> State<S> {
    fn current(&self, scope: &S) -> u64 {
        self.global
            .max(self.scopes.get(scope).copied().unwrap_or(0))
    }
}

pub(super) struct Generations<S> {
    state: Mutex<State<S>>,
    stripes: [tokio::sync::Mutex<()>; COMMIT_STRIPES],
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Commit<'a, S> {
    pub(super) scope: &'a S,
    pub(super) shared_key: &'a str,
    pub(super) generation: u64,
    pub(super) content_version: i64,
}

impl<S: Clone + Eq + Hash + Send + Sync> Generations<S> {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                seq: 0,
                global: 0,
                scopes: HashMap::new(),
                written: HashMap::new(),
            }),
            stripes: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut State<S>) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn current(&self, scope: &S) -> u64 {
        self.with(|s| s.current(scope))
    }

    pub(super) fn advance_scope(&self, scope: S) -> u64 {
        self.with(|s| {
            s.seq += 1;
            s.scopes.insert(scope, s.seq);
            s.seq
        })
    }

    pub(super) fn advance_all(&self) -> u64 {
        self.with(|s| {
            s.seq += 1;
            s.global = s.seq;
            s.scopes.clear();
            s.seq
        })
    }

    pub(super) fn is_stale(&self, scope: &S, generation: u64) -> bool {
        self.with(|s| generation < s.current(scope))
    }

    pub(super) async fn commit<F: Future<Output = ()> + Send>(
        &self,
        commit: Commit<'_, S>,
        write: impl FnOnce() -> F + Send,
    ) -> bool {
        let _stripe = self.stripes[stripe(commit.shared_key)].lock().await;
        if !self.reserve(&commit) {
            return false;
        }
        write().await;
        true
    }

    fn reserve(&self, commit: &Commit<'_, S>) -> bool {
        self.with(|s| {
            let superseded = s.written.get(commit.shared_key).is_some_and(|prev| {
                (commit.generation, commit.content_version)
                    < (prev.generation, prev.content_version)
            });
            if commit.generation < s.current(commit.scope) || superseded {
                return false;
            }
            if s.written.len() >= MAX_TRACKED_WRITTEN_VERSIONS {
                s.written.clear();
            }
            let written = Written {
                generation: commit.generation,
                content_version: commit.content_version,
            };
            s.written.insert(commit.shared_key.to_owned(), written);
            true
        })
    }
}

pub(super) fn stripe(key: &str) -> usize {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let hash = key
        .bytes()
        .fold(OFFSET, |h, b| (h ^ u64::from(b)).wrapping_mul(PRIME));
    usize::try_from(hash % COMMIT_STRIPES as u64).unwrap_or(0)
}
