// SPDX-License-Identifier: MPL-2.0
//! A bounded polygon search that can be resumed across AI updates.
use super::{Surface, ordered};
use glam::Vec3;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy)]
struct Node {
    previous: Option<(usize, Vec3, Vec3)>,
    point: Vec3,
    cost: f32,
    priority: u32,
}

pub(crate) struct Search {
    target: Vec3,
    goal: Option<usize>,
    best: (f32, usize),
    areas: u32,
    costs: [f32; 32],
    lower_bound: f32,
    limit: usize,
    nodes: HashMap<usize, Node>,
    open: BTreeSet<(u32, usize)>,
    pub(crate) exhausted: bool,
}

impl Search {
    pub(crate) fn new(
        start: (usize, Vec3),
        goal: Option<usize>,
        target: Vec3,
        areas: u32,
        costs: [f32; 32],
        limit: usize,
    ) -> Self {
        let (index, point) = start;
        // Fractional area prices scale the admissible A* lower bound.
        // The nearest partial endpoint is still measured in world units.
        let lower_bound = costs
            .iter()
            .enumerate()
            .filter_map(|(i, &price)| (areas & (1 << i) != 0).then_some(price))
            .fold(1.0, f32::min);
        let distance = point.distance(target);
        let priority = ordered(distance * lower_bound);
        let initial = Node {
            previous: None,
            point,
            cost: 0.,
            priority,
        };
        let mut open = BTreeSet::new();
        if goal != Some(index) {
            open.insert((priority, index));
        }
        Self {
            target,
            goal,
            best: (distance, index),
            areas,
            costs,
            lower_bound,
            limit,
            nodes: HashMap::from([(index, initial)]),
            open,
            exhausted: false,
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.open.is_empty()
    }

    pub(crate) fn advance(&mut self, surface: &Surface, budget: usize) -> usize {
        let mut performed = 0;
        while performed < budget {
            let Some((_, i)) = self.open.pop_first() else {
                break;
            };
            performed += 1;
            if self.goal == Some(i) {
                self.best = (0., i);
                self.open.clear();
                break;
            }
            let node = self.nodes[&i];
            let polygon = &surface.polygons[i];
            let area = polygon.area_mask.trailing_zeros() as usize;
            for &(next, left, right) in &polygon.exits {
                let mask = surface.polygons[next].area_mask;
                if mask & self.areas == 0 || node.previous.is_some_and(|(p, _, _)| p == next) {
                    continue;
                }
                let prior = self.nodes.get(&next);
                if prior.is_none() && self.nodes.len() >= self.limit {
                    self.exhausted = true;
                    continue;
                }
                let point = (left + right) * 0.5;
                let mut cost = node.cost + node.point.distance(point) * self.costs[area];
                let mut distance = point.distance(self.target);
                if self.goal == Some(next) {
                    cost += distance * self.costs[mask.trailing_zeros() as usize];
                    distance = 0.;
                }
                if let Some(old) = prior {
                    if cost >= old.cost {
                        continue;
                    }
                    self.open.remove(&(old.priority, next));
                }
                let priority = ordered(cost + distance * self.lower_bound);
                self.nodes.insert(
                    next,
                    Node {
                        previous: Some((i, left, right)),
                        point,
                        cost,
                        priority,
                    },
                );
                self.open.insert((priority, next));
                if distance < self.best.0 || self.goal == Some(next) {
                    self.best = (distance, next);
                }
            }
        }
        performed
    }

    pub(super) fn endpoint(&self) -> (usize, Vec3, f32) {
        let end = self.best.1;
        let node = self.nodes[&end];
        (end, node.point, node.cost)
    }

    pub(super) fn previous(&self, i: usize) -> Option<(usize, Vec3, Vec3)> {
        self.nodes.get(&i)?.previous
    }

    pub(crate) fn corridor(&self) -> (Vec<usize>, bool) {
        let mut cursor = self.best.1;
        let mut result = vec![cursor];
        while let Some((previous, _, _)) = self.nodes[&cursor].previous {
            result.push(previous);
            cursor = previous;
        }
        result.reverse();
        (result, self.goal == Some(self.best.1))
    }
}
