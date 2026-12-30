// SPDX-License-Identifier: MPL-2.0
//! 477810 selects a native r0 track. 475A70 evaluates three independent
//! cubic series at local seconds, using each knot as its time origin.
use super::*;

type Key = [f64; 5];
pub(super) struct Curve {
    keys: [Vec<Key>; 3],
    scale: Key,
}
fn word(bytes: &mut &[u8]) -> Result<u32> {
    let (raw, rest) = bytes.split_first_chunk().context("short r0 index")?;
    *bytes = rest;
    Ok(u32::from_le_bytes(*raw))
}
fn key(bytes: &mut &[u8]) -> Result<Key> {
    let mut values = [0.; 5];
    for v in &mut values {
        let (raw, rest) = bytes.split_first_chunk::<8>().context("short r0 knot")?;
        *bytes = rest;
        *v = f64::from_le_bytes(*raw);
        ensure!(v.is_finite() && v.abs() < 1e12, "invalid r0 coefficient");
    }
    Ok(values)
}
impl Curve {
    pub fn parse(mut data: &[u8], index: u32) -> Result<Self> {
        ensure!(word(&mut data)? == index, "r0 path index mismatch");
        let mut keys: [Vec<Key>; 3] = Default::default();
        for lane in &mut keys {
            let count = word(&mut data)?;
            ensure!((1..=16384).contains(&count), "invalid r0 lane length");
            for _ in 0..count {
                let k = key(&mut data)?;
                ensure!(
                    k[0] >= 0. && lane.last().is_none_or(|prev| prev[0] <= k[0]),
                    "invalid r0 knot time"
                );
                lane.push(k);
            }
        }
        let scale = key(&mut data)?;
        ensure!(
            data.is_empty() && scale[0] >= 0. && scale[4] > 0. && scale[0] / scale[4] <= 86400.,
            "invalid r0 duration"
        );
        Ok(Self { keys, scale })
    }
    fn sample(&self, elapsed: u64) -> ([f64; 3], bool) {
        let t = elapsed as f64 * self.scale[4] / 1000.;
        let done = t >= self.scale[0];
        let t = t.min(self.scale[0]);
        let result = std::array::from_fn(|i| {
            let lane = &self.keys[i];
            let [origin, a, b, c, d] = lane[lane.partition_point(|k| k[0] <= t).saturating_sub(1)];
            let dt = t - origin;
            let value = ((d * dt + c) * dt + b) * dt + a;
            if i < 2 {
                value * self.scale[1 + i]
            } else {
                value.clamp(0., 255.)
            }
        });
        (result, done)
    }
}
pub(super) struct Playing {
    pub curve: Curve,
    pub slot: i32,
    pub rect: [i32; 4],
    pub start: u64,
    pub hide: bool,
}
impl Playing {
    pub fn update(&self, h: &mut dyn HostServices, id: ClientId) -> Result<bool> {
        let ([dx, dy, alpha], done) = self.curve.sample(h.now_ms().saturating_sub(self.start));
        let [left, top, w, height] = self.rect;
        let x = left.saturating_add(dx as i32);
        let y = top.saturating_add(dy as i32);
        let layer = self.slot + 1;
        let ops = if done && self.hide {
            json!([{"op":"remove","id":layer}])
        } else {
            json!([
                {"op":"set_rect","id":layer,"rect":[x,y,w,height]},
                {"op":"set_opacity","id":layer,"opacity":alpha as u8}
            ])
        };
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
        Ok(done)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_polynomials_restart_at_each_knot() -> Result<()> {
        let mut bytes = 0u32.to_le_bytes().to_vec();
        for lane in [
            vec![[0., 0., 4., 0., 0.], [1., 4., 0., -2., 0.]],
            vec![[0., 3., 0., 0., 8.]],
            vec![[0., 255., -128., 0., 0.]],
        ] {
            bytes.extend((lane.len() as u32).to_le_bytes());
            for x in lane.into_iter().flatten() {
                bytes.extend(f64::to_le_bytes(x));
            }
        }
        for x in [2., -1., 2., 1., 2.] {
            bytes.extend(f64::to_le_bytes(x));
        }
        let c = Curve::parse(&bytes, 0)?;
        assert_eq!(c.sample(250), ([-2., 8., 191.], false));
        assert_eq!(c.sample(750), ([-3.5, 60., 63.], false));
        assert_eq!(c.sample(1000), ([-2., 134., 0.], true));
        assert!(Curve::parse(&bytes, 1).is_err());
        bytes.pop();
        assert!(Curve::parse(&bytes, 0).is_err());
        Ok(())
    }
}
