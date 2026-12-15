//! Power-domain tree. Each node is a device or subsystem with ordinal power
//! states (0 = off). A parent must be at least as awake as its most awake
//! child, so sleep runs children first and wake runs parents first.
use crate::types::PowerError;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeId(pub usize);

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub state: u8,
    pub max_state: u8,
}

#[derive(Default, Clone, Debug)]
pub struct PowerGraph {
    nodes: Vec<Node>,
}

impl PowerGraph {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    /// The first node added is the root domain. Nodes start at `max_state`.
    pub fn add(&mut self, name: &str, parent: Option<NodeId>, max_state: u8) -> Result<NodeId, PowerError> {
        if self.nodes.is_empty() != parent.is_none() {
            return Err(PowerError::NoSuchNode); // exactly one root, first
        }
        if let Some(p) = parent {
            if p.0 >= self.nodes.len() {
                return Err(PowerError::NoSuchNode);
            }
        }
        let id = NodeId(self.nodes.len());
        self.nodes.push(Node { name: name.into(), parent, children: Vec::new(), state: max_state, max_state });
        if let Some(p) = parent {
            self.nodes[p.0].children.push(id);
        }
        Ok(id)
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0)
    }

    pub fn find(&self, name: &str) -> Option<NodeId> {
        self.nodes.iter().position(|n| n.name == name).map(NodeId)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Set a node's state. Rejects states above `max_state`, and raising a
    /// child above its parent.
    pub fn set_state(&mut self, id: NodeId, state: u8) -> Result<(), PowerError> {
        let n = self.nodes.get(id.0).ok_or(PowerError::NoSuchNode)?;
        if state > n.max_state {
            return Err(PowerError::BadState);
        }
        if let Some(p) = n.parent {
            if state > self.nodes[p.0].state {
                return Err(PowerError::BadState);
            }
        }
        let n = &self.nodes[id.0];
        if state < n.state {
            // lowering a parent below an awake child is not allowed
            if n.children.iter().any(|c| self.nodes[c.0].state > state) {
                return Err(PowerError::BadState);
            }
        }
        self.nodes[id.0].state = state;
        Ok(())
    }

    /// Children before parents.
    pub fn sleep_order(&self) -> Vec<NodeId> {
        let mut out = Vec::with_capacity(self.nodes.len());
        if !self.nodes.is_empty() {
            self.post(NodeId(0), &mut out);
        }
        out
    }

    /// Parents before children.
    pub fn wake_order(&self) -> Vec<NodeId> {
        let mut v = self.sleep_order();
        v.reverse();
        v
    }

    fn post(&self, id: NodeId, out: &mut Vec<NodeId>) {
        for &c in &self.nodes[id.0].children {
            self.post(c, out);
        }
        out.push(id);
    }

    pub fn quiesced(&self) -> bool {
        self.nodes.iter().all(|n| n.state == 0)
    }

    /// Drop every node to state 0 in sleep order.
    pub fn sleep_all(&mut self) {
        for id in self.sleep_order() {
            self.nodes[id.0].state = 0;
        }
    }

    /// Raise every node to its max state in wake order.
    pub fn wake_all(&mut self) {
        for id in self.wake_order() {
            self.nodes[id.0].state = self.nodes[id.0].max_state;
        }
    }
}
