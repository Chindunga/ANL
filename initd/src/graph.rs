//! Dependency graph: validation, deterministic ordering, parallel boot waves.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::unit::Unit;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    DuplicateUnit(String),
    MissingRequired { unit: String, requires: String },
    /// Two units claim the same endpoint.
    DuplicateEndpoint { endpoint: String, first: String, second: String },
    /// Units involved in one or more dependency cycles.
    Cycle(Vec<String>),
}

pub struct Graph {
    index: BTreeMap<String, usize>,
    names: Vec<String>,
    requires: Vec<Vec<usize>>,
    wants: Vec<Vec<usize>>,
    after: Vec<Vec<usize>>,
    waves: Vec<Vec<usize>>,
    order: Vec<usize>,
}

impl Graph {
    /// Indices in the graph match positions in `units`.
    pub fn build(units: &[Unit]) -> Result<Graph, GraphError> {
        let n = units.len();
        let mut index = BTreeMap::new();
        let mut names = Vec::with_capacity(n);
        for (i, u) in units.iter().enumerate() {
            if index.insert(u.name.clone(), i).is_some() {
                return Err(GraphError::DuplicateUnit(u.name.clone()));
            }
            names.push(u.name.clone());
        }

        let mut owners: BTreeMap<&str, &str> = BTreeMap::new();
        for u in units {
            for e in &u.endpoints {
                if let Some(first) = owners.insert(e.as_str(), u.name.as_str()) {
                    return Err(GraphError::DuplicateEndpoint {
                        endpoint: e.clone(),
                        first: String::from(first),
                        second: u.name.clone(),
                    });
                }
            }
        }

        let soft = |list: &Vec<String>| -> Vec<usize> {
            list.iter().filter_map(|x| index.get(x).copied()).collect()
        };

        let mut requires = Vec::with_capacity(n);
        let mut wants = Vec::with_capacity(n);
        let mut after = Vec::with_capacity(n);
        for u in units {
            let mut req = Vec::new();
            for r in &u.requires {
                match index.get(r) {
                    Some(&j) => req.push(j),
                    None => {
                        return Err(GraphError::MissingRequired {
                            unit: u.name.clone(),
                            requires: r.clone(),
                        })
                    }
                }
            }
            requires.push(req);
            wants.push(soft(&u.wants));
            after.push(soft(&u.after));
        }

        let deps_all: Vec<Vec<usize>> = (0..n)
            .map(|i| {
                let mut d: Vec<usize> = requires[i]
                    .iter()
                    .chain(&wants[i])
                    .chain(&after[i])
                    .copied()
                    .collect();
                d.sort_unstable();
                d.dedup();
                d
            })
            .collect();

        // Kahn's algorithm by levels: each wave can start in parallel.
        let mut placed = alloc::vec![false; n];
        let mut placed_count = 0;
        let mut waves: Vec<Vec<usize>> = Vec::new();
        loop {
            let mut wave: Vec<usize> = (0..n)
                .filter(|&i| !placed[i] && deps_all[i].iter().all(|&d| placed[d]))
                .collect();
            if wave.is_empty() {
                break;
            }
            wave.sort_by(|&a, &b| names[a].cmp(&names[b]));
            for &i in &wave {
                placed[i] = true;
            }
            placed_count += wave.len();
            waves.push(wave);
        }

        if placed_count < n {
            // Prune everything that merely hangs off a cycle.
            let mut alive: Vec<bool> = placed.iter().map(|p| !p).collect();
            loop {
                let mut changed = false;
                for i in 0..n {
                    if alive[i] && !(0..n).any(|j| alive[j] && deps_all[j].contains(&i)) {
                        alive[i] = false;
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
            let mut cyc: Vec<String> =
                (0..n).filter(|&i| alive[i]).map(|i| names[i].clone()).collect();
            cyc.sort();
            return Err(GraphError::Cycle(cyc));
        }

        let order = waves.iter().flatten().copied().collect();
        Ok(Graph { index, names, requires, wants, after, waves, order })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
    pub fn name(&self, i: usize) -> &str {
        &self.names[i]
    }
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }
    pub fn requires(&self, i: usize) -> &[usize] {
        &self.requires[i]
    }
    pub fn wants(&self, i: usize) -> &[usize] {
        &self.wants[i]
    }
    pub fn after(&self, i: usize) -> &[usize] {
        &self.after[i]
    }
    /// A valid start order (dependencies first, ties by name).
    pub fn order(&self) -> &[usize] {
        &self.order
    }
    /// Units grouped into levels that can start in parallel.
    pub fn waves(&self) -> &[Vec<usize>] {
        &self.waves
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(name: &str, req: &[&str], after: &[&str]) -> Unit {
        let mut x = Unit::new(name, "/bin/x");
        x.requires = req.iter().map(|s| s.to_string()).collect();
        x.after = after.iter().map(|s| s.to_string()).collect();
        x
    }

    #[test]
    fn waves_are_levels() {
        let units = [u("netd", &["devmgr"], &["logd"]), u("logd", &[], &[]), u("devmgr", &[], &[])];
        let g = Graph::build(&units).unwrap();
        let waves: Vec<Vec<&str>> =
            g.waves().iter().map(|w| w.iter().map(|&i| g.name(i)).collect()).collect();
        assert_eq!(waves, vec![vec!["devmgr", "logd"], vec!["netd"]]);
    }

    #[test]
    fn missing_required_is_error_but_missing_after_is_not() {
        let units = [u("a", &["ghost"], &[])];
        assert!(matches!(Graph::build(&units), Err(GraphError::MissingRequired { .. })));
        let units = [u("a", &[], &["ghost"])];
        assert!(Graph::build(&units).is_ok());
    }

    #[test]
    fn detects_cycles_and_ignores_downstream() {
        let units = [u("a", &["b"], &[]), u("b", &["a"], &[]), u("c", &["a"], &[]), u("d", &[], &[])];
        assert_eq!(
            Graph::build(&units).err(),
            Some(GraphError::Cycle(vec!["a".to_string(), "b".to_string()]))
        );
    }

    #[test]
    fn self_dependency_is_a_cycle() {
        let units = [u("a", &["a"], &[])];
        assert!(matches!(Graph::build(&units), Err(GraphError::Cycle(_))));
    }

    #[test]
    fn duplicate_endpoints_rejected() {
        let mut a = u("a", &[], &[]);
        let mut b = u("b", &[], &[]);
        a.endpoints = vec!["x.sock".to_string()];
        b.endpoints = vec!["x.sock".to_string()];
        assert!(matches!(Graph::build(&[a, b]), Err(GraphError::DuplicateEndpoint { .. })));
    }

    #[test]
    fn duplicate_names_rejected() {
        let units = [u("a", &[], &[]), u("a", &[], &[])];
        assert!(matches!(Graph::build(&units), Err(GraphError::DuplicateUnit(_))));
    }
}
