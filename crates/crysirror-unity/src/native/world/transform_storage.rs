// SPDX-License-Identifier: MPL-2.0
//! Transform.hierarchyCapacity is shared by every node under the same root.
//! Keep the reservation on the traversal buffer itself. A transform's rotation
//! order, on the other hand, travels with that node when it changes parent.
use super::{Error, HashMap, Kind, R, World, host};

#[derive(Default)]
pub(super) struct Storage {
    members: HashMap<i32, Vec<i32>>,
    orders: HashMap<i32, i32>,
}

impl Storage {
    pub(super) fn joined_parent(&mut self, tr: i32) {
        self.members.remove(&tr);
    }

    pub(super) fn retire(&mut self, tr: i32) {
        self.members.remove(&tr);
        self.orders.remove(&tr);
    }
}

fn capacity_error() -> Error {
    Error::ResourceLimit("Unity Transform hierarchy storage".into())
}

fn resize(members: &mut Vec<i32>, requested: i32, limit: Option<usize>) -> R<()> {
    let requested = usize::try_from(requested).map_err(|_| host("negative hierarchy capacity"))?;
    let count = requested.max(members.len());
    if count > members.capacity() {
        // World::insert bounds the number of live objects even for a VM
        // without an explicit native allocation limit.
        if count > crate::MAX_OBJECTS || limit.is_some_and(|bytes| count > bytes / size_of::<i32>())
        {
            return Err(capacity_error());
        }
        members
            .try_reserve_exact(count - members.len())
            .map_err(|_| capacity_error())?;
    } else if count < members.capacity() {
        let mut smaller = Vec::new();
        smaller
            .try_reserve_exact(count)
            .map_err(|_| capacity_error())?;
        smaller.extend_from_slice(members);
        *members = smaller;
    }
    Ok(())
}

impl World {
    pub(crate) fn rotation_order(&self, tr: i32) -> R<i32> {
        self.tr(tr)?;
        // RotationOrder.OrderZXY, the order used by Quaternion.Euler.
        Ok(self.transform_storage.orders.get(&tr).copied().unwrap_or(4))
    }

    pub(crate) fn set_rotation_order(&mut self, tr: i32, order: i32) -> R<()> {
        self.tr(tr)?;
        if !(0..=5).contains(&order) {
            return Err(host("invalid Transform rotation order"));
        }
        self.transform_storage.orders.insert(tr, order);
        Ok(())
    }

    pub(crate) fn hierarchy_storage(
        &mut self,
        tr: i32,
        requested: Option<i32>,
        limit: Option<usize>,
    ) -> R<(i32, i32)> {
        let mut root = tr;
        let mut depth = 0;
        while let Some(parent) = self.tr(root)?.parent {
            depth += 1;
            if depth >= self.objects.len() {
                return Err(host("cyclic Transform parent chain"));
            }
            root = parent;
        }
        // Walk the live children, including inactive nodes. Rebuild in place
        // so a move, a clone or a destroy needs no separate invalidation.
        let members = self.transform_storage.members.entry(root).or_default();
        members.clear();
        if members.capacity() == 0 {
            resize(members, 1, limit)?;
        }
        members.push(root);
        let mut i = 0;
        while i < members.len() {
            let Some(Kind::Transform(node)) = self.objects.get(&members[i]).map(|o| &o.kind) else {
                return Err(host("invalid Transform in hierarchy"));
            };
            if node.children.len() > self.objects.len() - members.len() {
                return Err(host("cyclic Transform children"));
            }
            let needed = members.len() + node.children.len();
            if needed > members.capacity() {
                let bound = limit.map_or(usize::MAX, |n| n / size_of::<i32>());
                let growth = members
                    .capacity()
                    .saturating_mul(2)
                    .min(bound)
                    .min(crate::MAX_OBJECTS);
                let target = i32::try_from(needed.max(growth)).map_err(|_| capacity_error())?;
                resize(members, target, limit)?;
            }
            members.extend_from_slice(&node.children);
            i += 1;
        }
        if let Some(n) = requested {
            resize(members, n, limit)?;
        }
        Ok((
            i32::try_from(members.len()).map_err(|_| capacity_error())?,
            i32::try_from(members.capacity()).map_err(|_| capacity_error())?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservation_survives_failed_growth_and_cannot_drop_live_members() -> R<()> {
        let mut ids = vec![5, 9, 11];
        resize(&mut ids, 12, Some(48))?;
        let allocated = ids.capacity();
        assert!(allocated >= 12);
        assert!(resize(&mut ids, 32, Some(48)).is_err());
        assert!(resize(&mut ids, -1, None).is_err());
        assert!(resize(&mut ids, i32::MAX, None).is_err());
        assert_eq!(ids.capacity(), allocated);
        resize(&mut ids, 1, None)?;
        assert_eq!(ids, [5, 9, 11]);
        Ok(())
    }
}
