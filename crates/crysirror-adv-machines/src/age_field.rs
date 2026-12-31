// SPDX-License-Identifier: MPL-2.0
//! SYS4415, SYS4422 and SYS4424 AGERC field geometry. The DLL's exports are represented by
//! typed operations. No guest address or host library crosses this boundary.
use super::*;
#[path = "age_field_clash.rs"]
mod clash;
#[path = "age_field_query.rs"]
mod query;

const SIDE: usize = 100;
const COORDS: usize = SIDE * SIDE;
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Bank {
    Wall,
    Land,
    Event,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Column {
    X,
    Y,
    Count,
    Value,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Function {
    Copy(Bank, Column),
    MapParams,
    InitRect,
    ChParams,
    Clash,
    Land,
    Event,
}

impl Function {
    fn resolve(name: &str) -> Result<Self> {
        use Bank::{Event, Land, Wall};
        use Column::{Count, Value, X, Y};
        Ok(match name {
            "_SetMapWallPX@20" => Self::Copy(Wall, X),
            "_SetMapWallPY@20" => Self::Copy(Wall, Y),
            "_SetMapWallPN@20" => Self::Copy(Wall, Count),
            "_SetMapWallCr@20" => Self::Copy(Wall, Value),
            "_SetMapLandPX@20" => Self::Copy(Land, X),
            "_SetMapLandPY@20" => Self::Copy(Land, Y),
            "_SetMapLandPN@20" => Self::Copy(Land, Count),
            "_SetMapLandIdx@20" => Self::Copy(Land, Value),
            "_SetMapEvPX@20" => Self::Copy(Event, X),
            "_SetMapEvPY@20" => Self::Copy(Event, Y),
            "_SetMapEvPN@20" => Self::Copy(Event, Count),
            "_SetMapParams@20" => Self::MapParams,
            "_InitRect@20" => Self::InitRect,
            "_SetChParams@20" => Self::ChParams,
            "_FindClash@20" => Self::Clash,
            "_GetLand@20" => Self::Land,
            "_GetEv@20" => Self::Event,
            _ => anyhow::bail!("unsupported AGERC field export {name}"),
        })
    }
    // AGERC+1100..12FF copy fixed array extents even when the script
    // offers larger data windows (e.g. 20,000 cells for wall X).
    fn cells(self) -> usize {
        match self {
            Self::Copy(_, Column::X | Column::Y) => COORDS,
            Self::Copy(..) => SIDE,
            Self::MapParams => 3,
            Self::ChParams => 5,
            Self::InitRect => 0,
            Self::Clash => 7,
            Self::Land | Self::Event => 2,
        }
    }
}

struct Polygon<'a> {
    points: &'a [[i32; 2]],
    bounds: [i32; 4],
    index: i32,
}
struct Wall<'a> {
    x: &'a [i32],
    y: &'a [i32],
    points: &'a [[i32; 2]],
    bounds: [i32; 4],
    cr: i32,
}

#[derive(Default, Serialize, Deserialize)]
struct Geometry {
    x: Vec<i32>,
    y: Vec<i32>,
    counts: Vec<i32>,
    values: Vec<i32>,
    // The rectangle pass snapshots vertices separately from the live arrays.
    points: Vec<[i32; 2]>,
    bounds: Vec<[i32; 4]>,
}
impl Geometry {
    fn column(&mut self, column: Column) -> &mut Vec<i32> {
        match column {
            Column::X => &mut self.x,
            Column::Y => &mut self.y,
            Column::Count => &mut self.counts,
            Column::Value => &mut self.values,
        }
    }
    fn rows(&self, n: usize) -> Result<impl Iterator<Item = std::ops::Range<usize>> + '_> {
        ensure!(
            n <= SIDE && self.counts.iter().take(n).all(|&v| v <= SIDE as i32),
            "AGERC polygon exceeds geometry bank"
        );
        Ok((0..n).map(|i| {
            let start = i * SIDE;
            start..start + self.counts.get(i).copied().unwrap_or(0).max(0) as usize
        }))
    }
    fn prepare(&mut self, n: usize) -> Result<()> {
        ensure!(n <= SIDE, "AGERC polygon count");
        let len = n * SIDE;
        self.points.resize(self.points.len().max(len), [0; 2]);
        self.bounds.resize(self.bounds.len().max(n), [0; 4]);
        self.x.resize(self.x.len().max(len), 0);
        self.y.resize(self.y.len().max(len), 0);
        Ok(())
    }
    // 1340..1608: min X/Y reset each time, the existing max X/Y are
    // read before the vertex loop. A smaller second map can retain them.
    fn init_rect(&mut self, n: usize) -> Result<()> {
        self.prepare(n)?;
        let rows: Vec<_> = self.rows(n)?.collect();
        for (i, row) in rows.into_iter().enumerate() {
            let [left, top, right, bottom] = &mut self.bounds[i];
            *left = i32::MAX;
            *top = i32::MAX;
            for j in row {
                let (x, y) = (self.x[j], self.y[j]);
                self.points[j] = [x, y];
                *left = (*left).min(x);
                *top = (*top).min(y);
                *right = (*right).max(x);
                *bottom = (*bottom).max(y);
            }
        }
        Ok(())
    }
    fn polygons(&mut self, n: usize) -> Result<Vec<Polygon<'_>>> {
        self.prepare(n)?;
        Ok(self
            .rows(n)?
            .enumerate()
            .map(|(i, r)| Polygon {
                points: &self.points[r],
                bounds: self.bounds[i],
                index: self.values.get(i).copied().unwrap_or(0),
            })
            .collect())
    }
    fn walls(&mut self, n: usize) -> Result<Vec<Wall<'_>>> {
        self.prepare(n)?;
        Ok(self
            .rows(n)?
            .enumerate()
            .map(|(i, r)| Wall {
                x: &self.x[r.clone()],
                y: &self.y[r.clone()],
                points: &self.points[r],
                bounds: self.bounds[i],
                cr: self.values.get(i).copied().unwrap_or(0),
            })
            .collect())
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Field {
    slots: BTreeMap<u32, Function>,
    geometry: [Geometry; 3],
    counts: [usize; 3],
    character: clash::Character,
}
impl Field {
    pub(super) fn clear_bindings(&mut self) {
        self.slots.clear();
    }

    pub(super) fn bind(&mut self, slot: u32, name: &str) -> Result<()> {
        self.slots.remove(&slot);
        self.slots.insert(slot, Function::resolve(name)?);
        Ok(())
    }
    fn invoke(&mut self, f: Function, cells: &mut [i32]) -> Result<i32> {
        ensure!(cells.len() >= f.cells(), "short AGERC argument array");
        let [walls, land, events] = self.counts;
        match f {
            Function::Copy(bank, column) => {
                let target = self.geometry[bank as usize].column(column);
                target.clear();
                target.extend_from_slice(&cells[..f.cells()]);
            }
            Function::MapParams => {
                let counts = [cells[0], cells[1], cells[2]];
                ensure!(
                    counts.iter().all(|&n| n <= SIDE as i32),
                    "AGERC map count exceeds capacity"
                );
                self.counts = counts.map(|n| n.max(0) as usize);
            }
            Function::InitRect => {
                for (g, n) in self.geometry.iter_mut().zip(self.counts) {
                    g.init_rect(n)?;
                }
            }
            Function::ChParams => return self.character.set(cells),
            Function::Clash => return self.character.find(cells, &self.geometry[0].walls(walls)?),
            Function::Land => return query::get_land(cells, &self.geometry[1].polygons(land)?),
            Function::Event => return query::get_ev(cells, &self.geometry[2].polygons(events)?),
        }
        Ok(0)
    }
}

impl Script {
    pub(super) fn field_call(&self, s: &mut State, slot: u32, a: [Arg; 11]) -> Result<Output> {
        let f = *s
            .age
            .agerc
            .field
            .slots
            .get(&slot)
            .with_context(|| format!("unbound AGERC field export {slot}"))?;
        let result = self.key(a[1], false)?;
        let first = self.key(a[2], false)?;
        let supplied = self.num(s, a[3])?;
        ensure!(
            supplied >= f.cells() as i32,
            "short AGERC field buffer ({supplied})"
        );
        self.key(a[4], false)?;
        self.num(s, a[5])?;
        let mut cells = vec![0; f.cells()];
        if !cells.is_empty() {
            let last = a[2]
                .1
                .checked_add(cells.len() as u32 - 1)
                .context("AGERC argument overflow")?;
            let key = self.key(Arg(a[2].0, last), false)?;
            ensure!(
                key.checked_sub(first) == Some(cells.len() as u32 - 1),
                "noncontiguous AGERC bank"
            );
            for (i, v) in cells.iter_mut().enumerate() {
                *v = s.ints.get(&(first + i as u32)).copied().unwrap_or_default();
            }
        }
        let rc = s.age.agerc.field.invoke(f, &mut cells)?;
        if matches!(f, Function::Clash) && rc != 0 {
            for (i, v) in cells.into_iter().enumerate() {
                s.put(first + i as u32, v)?;
            }
        }
        s.put(result, rc)?;
        Ok(Output::Continue)
    }
}
