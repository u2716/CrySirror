// SPDX-License-Identifier: MPL-2.0
//! UnityPlayer A26280, A2B660, A213F0, A24450. Begin seeds the open
//! list. Each update pops at most the requested number of candidates.
// End reconstructs the best corridor. Copy consumes it, even if truncated.
use super::{
    FAILURE, IN_PROGRESS, INVALID_PARAM, PARTIAL, SUCCESS, baked::QuerySurface, poly_id, resolve,
    to_local,
};
use crate::navmesh::search::Search;
use glam::Vec3;

const OUT_OF_NODES: i32 = 32;

struct Pending {
    start: u64,
    end: u64,
    search: Search,
}

pub(super) struct Query {
    limit: usize,
    status: i32,
    pending: Option<Pending>,
    path: Vec<u64>,
}

impl Query {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            status: 0,
            pending: None,
            path: Vec::new(),
        }
    }

    pub(super) fn begin(
        &mut self,
        surfaces: &[QuerySurface],
        (start, from): (u64, Vec3),
        (end, target): (u64, Vec3),
        areas: u32,
        costs: [f32; 32],
    ) -> i32 {
        self.path.clear();
        self.pending = None;
        self.status = FAILURE | INVALID_PARAM;
        let (Some((a, i)), Some((b, j))) = (resolve(surfaces, start), resolve(surfaces, end))
        else {
            return self.status;
        };
        // A263BD tests only the source. A masked destination can give a partial path.
        if a.surface.poly_area(i).is_none_or(|area| area & areas == 0) || self.limit == 0 {
            self.status = FAILURE;
            return self.status;
        }
        let search = Search::new(
            (i, to_local(a, from)),
            (a.key == b.key).then_some(j),
            to_local(a, target),
            areas,
            costs,
            self.limit,
        );
        self.status = if search.done() { SUCCESS } else { IN_PROGRESS };
        self.pending = Some(Pending { start, end, search });
        self.status
    }

    pub(super) fn update(&mut self, surfaces: &[QuerySurface], iterations: i32) -> (i32, i32) {
        if self.status & IN_PROGRESS == 0 {
            return (self.status, 0);
        }
        let Some(pending) = self.pending.as_mut() else {
            return (FAILURE, 0);
        };
        // A2B6BD validates both refs again before every slice. Rebuilding
        // an instance invalidates its generation, even at the same index.
        let (Some((start, _)), Some(_)) = (
            resolve(surfaces, pending.start),
            resolve(surfaces, pending.end),
        ) else {
            self.pending = None;
            self.status = FAILURE;
            return (FAILURE, 0);
        };
        let search = &mut pending.search;
        let count = search.advance(&start.surface, iterations.max(0) as usize);
        self.status = if search.done() { SUCCESS } else { IN_PROGRESS };
        if search.exhausted {
            self.status |= OUT_OF_NODES
        }
        (self.status, count as i32)
    }

    pub(super) fn end(&mut self) -> (i32, i32) {
        let Some(pending) = self.pending.take() else {
            self.status = 0;
            self.path.clear();
            return (FAILURE, 0);
        };
        let (indices, complete) = pending.search.corridor();
        let key = (pending.start >> 32) as u32;
        self.path = indices.into_iter().map(|i| poly_id(key, i)).collect();
        self.status = SUCCESS | (self.status & OUT_OF_NODES);
        if !complete {
            self.status |= PARTIAL
        }
        (self.status, self.path.len() as i32)
    }

    pub(super) fn take(&mut self, capacity: usize) -> Vec<u64> {
        self.pending = None;
        self.status = 0;
        let mut path = std::mem::take(&mut self.path);
        path.truncate(capacity);
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        managed::{Fields, Value},
        navmesh::{Surface, tests::rectangle},
    };
    use glam::Quat;

    fn two_tiles() -> QuerySurface {
        let surface = Surface::decode(&Fields(vec![
            (
                "m_NavMeshTiles".into(),
                Value::Array(vec![rectangle(0, 0x8000, 1), rectangle(1, 0x8004, 3)]),
            ),
            (
                "m_NavMeshBuildSettings".into(),
                Value::Struct(Fields(vec![("agentClimb".into(), Value::Float(0.3))])),
            ),
        ]))
        .unwrap();
        QuerySurface {
            key: 5,
            surface: surface.into(),
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            agent: 3,
        }
    }

    #[test]
    fn rotated_surface_is_clipped_by_the_world_box() {
        let mut mesh = two_tiles();
        mesh.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        mesh.position = Vec3::new(4., 2., 1.);
        let query = mesh.position + Vec3::new(0.5, 0.25, 0.5);
        let meshes = [mesh];
        let map = |half, agent| super::super::map_location(&meshes, query, half, agent, 1);
        let (id, hit) = map(Vec3::new(0.75, 0.1, 0.1), -1);
        assert_eq!(id, poly_id(5, 0));
        assert!(hit.abs_diff_eq(Vec3::new(4., 2.25, 1.5), 1e-5));
        assert_eq!(map(Vec3::new(0.1, 0.75, 0.1), 3), (0, Vec3::ZERO));
        assert_eq!(map(Vec3::ONE, 4), (0, Vec3::ZERO));
    }

    #[test]
    fn move_rejects_a_masked_or_retired_polygon_without_losing_the_input_ref() {
        let meshes = [two_tiles()];
        let from = Vec3::new(0.25, 0., 0.5);
        let target = Vec3::new(1.75, 0., 0.5);
        let moved =
            |key, mask| super::super::move_location(&meshes, poly_id(key, 0), from, target, mask);
        assert_eq!(moved(5, 1), (poly_id(5, 1), target));
        assert_eq!(moved(5, 2), (poly_id(5, 0), from));
        assert_eq!(moved(6, 1), (poly_id(6, 0), from));
        assert_eq!(super::super::element_address(32, 2, 24).unwrap(), 80);
        assert!(super::super::element_address(usize::MAX, 1, 24).is_err());
    }

    #[test]
    fn updates_consume_iterations_and_copy_consumes_the_result() {
        let meshes = [two_tiles()];
        let start = (poly_id(5, 0), Vec3::new(0.25, 0., 0.5));
        let end = (poly_id(5, 1), Vec3::new(1.75, 0., 0.5));
        let mut q = Query::new(2);
        assert_eq!(q.begin(&meshes, start, end, 1, [1.; 32]), IN_PROGRESS);
        assert_eq!(q.update(&meshes, 0), (IN_PROGRESS, 0));
        assert_eq!(q.update(&meshes, 1), (IN_PROGRESS, 1));
        assert_eq!(q.update(&meshes, 5), (SUCCESS, 1));
        assert_eq!(q.update(&meshes, 5), (SUCCESS, 0));
        assert_eq!(q.end(), (SUCCESS, 2));
        assert_eq!(q.take(1), vec![start.0]);
        assert!(q.take(2).is_empty());
        assert_eq!(q.begin(&meshes, start, start, 1, [1.; 32]), SUCCESS);
        assert_eq!(q.end(), (SUCCESS, 1));
        assert_eq!(q.take(3), vec![start.0]);
    }

    #[test]
    fn node_limit_and_rebuilt_tiles_have_distinct_results() {
        let mut meshes = [two_tiles()];
        let start = (poly_id(5, 0), Vec3::new(0.25, 0., 0.5));
        let end = (poly_id(5, 1), Vec3::new(1.75, 0., 0.5));
        let mut q = Query::new(1);
        assert_eq!(q.begin(&meshes, start, end, 2, [1.; 32]), FAILURE);
        assert_eq!(q.begin(&meshes, start, end, 1, [1.; 32]), IN_PROGRESS);
        assert_eq!(q.update(&meshes, 2), (SUCCESS | OUT_OF_NODES, 1));
        assert_eq!(q.end(), (SUCCESS | OUT_OF_NODES | PARTIAL, 1));
        assert_eq!(q.take(4), vec![start.0]);
        assert_eq!(q.begin(&meshes, start, end, 1, [1.; 32]), IN_PROGRESS);
        meshes[0].key += 1;
        assert_eq!(q.update(&meshes, 1), (FAILURE, 0));
        assert_eq!(q.end(), (FAILURE, 0));
        assert!(q.take(4).is_empty());
        assert_eq!(
            q.begin(&meshes, start, end, 1, [1.; 32]),
            FAILURE | INVALID_PARAM
        );
    }
}
