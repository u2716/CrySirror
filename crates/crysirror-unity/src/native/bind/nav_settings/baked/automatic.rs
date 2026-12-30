// SPDX-License-Identifier: MPL-2.0
//! Links generated with NavMeshData. Each registration owns its own
//! connections, even when the same data asset is installed more than once.
use super::{Fields, Instances, Link, Quat, R, height, host};
use crate::managed::Value;
use std::{collections::BTreeMap, sync::Arc};

// Win64 9FAFD0..9FB068 consumes a 32-byte AutoOffMeshLinkData. It
// copies both positions directly, uses world up, and reads type, area
// and direction at +28, +30 and +31. The radius at +24 is not a width:
// this path passes zero width, no component ID and the asset's agent ID.
pub(super) fn read(f: &Fields, agent: i32) -> R<Vec<Link>> {
    let Some(rows) = f.get("m_OffMeshLinks") else {
        return Ok(Vec::new());
    };
    let Value::Array(rows) = rows else {
        return Err(host("NavMeshData.m_OffMeshLinks array"));
    };
    rows.iter()
        .map(|row| {
            let Value::Struct(row) = row else {
                return Err(host("NavMeshData AutoOffMeshLinkData record"));
            };
            let endpoint = |name| {
                row.get(name)
                    .and_then(height::vertex)
                    .ok_or_else(|| host(format!("AutoOffMeshLinkData.{name}")))
            };
            let integer = |name, max| {
                row.int(name)
                    .filter(|v| (0..=max).contains(v))
                    .ok_or_else(|| host(format!("AutoOffMeshLinkData.{name}")))
            };
            Ok(Link {
                start: endpoint("m_Start")?,
                end: endpoint("m_End")?,
                kind: integer("m_LinkType", i64::from(u16::MAX))? as u16,
                area: integer("m_Area", 31)? as u32,
                bidirectional: integer("m_LinkDirection", 1)? != 0,
                agent,
                rotation: Quat::IDENTITY,
                active: true,
                cost: -1.,
                owner: 0,
                width: 0.,
            })
        })
        .collect()
}

impl Instances {
    pub(super) fn publish_automatic(&mut self, connections: Vec<Link>) -> R<Arc<[i32]>> {
        // Reserve the entire handle range before publishing the first row.
        let count = i32::try_from(connections.len()).map_err(|_| host("too many NavMesh links"))?;
        let end = self
            .next_link
            .checked_add(count)
            .ok_or_else(|| host("NavMesh link handle space exhausted"))?;
        let handles: Vec<_> = (1..=count).map(|i| self.next_link + i).collect();
        self.links.extend(handles.iter().copied().zip(connections));
        self.next_link = end;
        Ok(handles.into())
    }
}

pub(super) fn remove(links: &mut BTreeMap<i32, Link>, handles: &[i32]) {
    for handle in handles {
        links.remove(handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn data(kind: i64, area: i64, direction: i64) -> Fields {
        let record = Fields(vec![
            ("m_Start".into(), Value::Floats(vec![-1., 1., 2.])),
            ("m_End".into(), Value::Floats(vec![3., 0., 2.])),
            ("m_Radius".into(), Value::Float(0.25)),
            ("m_LinkType".into(), Value::Int(kind)),
            ("m_Area".into(), Value::Int(area)),
            ("m_LinkDirection".into(), Value::Int(direction)),
        ]);
        Fields(vec![(
            "m_OffMeshLinks".into(),
            Value::Array(vec![Value::Struct(record)]),
        )])
    }

    #[test]
    fn drop_and_jump_links_are_owned_by_their_registration() {
        let mut table = Instances::default();
        let drops = table
            .publish_automatic(read(&data(1, 3, 0), 42).unwrap())
            .unwrap();
        let jumps = table
            .publish_automatic(read(&data(2, 4, 1), 5).unwrap())
            .unwrap();
        let drop = table.links[&drops[0]];
        assert_eq!((drop.kind, drop.agent, drop.area), (1, 42, 3));
        assert_eq!(drop.start, Vec3::new(-1., 1., 2.));
        assert_eq!(drop.end, Vec3::new(3., 0., 2.));
        assert!(!drop.bidirectional);
        assert_eq!(drop.width, 0.);
        remove(&mut table.links, &drops);
        assert!(!table.links.contains_key(&drops[0]));
        let jump = table.links[&jumps[0]];
        assert_eq!((jump.kind, jump.agent, jump.area), (2, 5, 4));
        assert!(jump.bidirectional);
    }

    #[test]
    fn invalid_connections_cannot_publish_partial_data() {
        for row in [
            data(1, 32, 0),
            data(1, -1, 1),
            data(2, 0, 2),
            data(-1, 0, 0),
        ] {
            assert!(read(&row, 0).is_err());
        }
        let mut table = Instances::default();
        table.next_link = i32::MAX - 1;
        let row = read(&data(1, 3, 0), 0).unwrap()[0];
        assert!(table.publish_automatic(vec![row, row]).is_err());
        assert!(table.links.is_empty());
        assert_eq!(table.next_link, i32::MAX - 1);
    }
}
