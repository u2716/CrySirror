// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 2019 0403 field emitters. The native prewarm pass deliberately
//! differs from a live draw tick. All particle and launch RNG state is saved.
use super::*;

const SLOTS: usize = 1024;
const MAX_EMITTERS: usize = 256;
type Random = (u32, u32);

#[derive(Clone, Default, Serialize, Deserialize)]
pub(in crate::pajamas) struct Emitters {
    // The native linked list is traversed in creation order. Sorting by
    // script id would send the same random numbers to different emitters.
    list: Vec<Emitter>,
    serial: u32,
    wind: [f32; 3],
    wind_timer: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Emitter {
    id: i32,
    file: String,
    limit: usize,
    center: [f32; 3],
    spread: [f32; 3],
    initial: [f32; 3],
    approach: f32,
    terminal: f32,
    drift: f32,
    jitter: f32,
    interval: [i32; 2],
    next: i32,
    timer: i32,
    count: usize,
    slots: Vec<Particle>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::pajamas) struct Particle {
    pub(in crate::pajamas) position: [f32; 3],
    pub(in crate::pajamas) alpha: f32,
    pub(in crate::pajamas) serial: u32,
    active: bool,
    velocity: [f32; 3],
    offset: [f32; 3],
    drift: f32,
    life: i32,
}

// 47F88B is the same CRT stream consumed by the SF0001 random instruction.
// 459660 also consumes timeGetTime's low word and the separate counter.
fn rand(rng: &mut Random) -> u32 {
    rng.0 = rng.0.wrapping_mul(214013).wrapping_add(2531011);
    (rng.0 >> 16) & 32767
}
fn unit(rng: &mut Random) -> f32 {
    rand(rng) as f32 / 32768.
}
fn range(rng: &mut Random, clock: u32, [lo, hi]: [i32; 2]) -> i32 {
    let n = rand(rng).wrapping_add(clock & 65535).wrapping_add(rng.1);
    rng.1 = rng.1.wrapping_add(1);
    let width = hi.wrapping_sub(lo).wrapping_add(1) as u32;
    lo.wrapping_add((n % width) as i32)
}
fn finite(a: &[f32]) -> bool {
    a.iter().all(|v| v.is_finite())
}

impl Emitter {
    // 45D7D0 consumes all seven CRT draws even with zero initial velocity.
    fn spawn(&self, rng: &mut Random, serial: &mut u32) -> Particle {
        let p = Particle {
            position: std::array::from_fn(|i| self.center[i] + (unit(rng) - 0.5) * self.spread[i]),
            velocity: self.initial.map(|v| (unit(rng) + 0.5) * v),
            drift: (unit(rng) + 0.5) * self.drift,
            offset: [0.; 3],
            alpha: 1.,
            life: 600,
            active: false,
            serial: *serial,
        };
        *serial = serial.wrapping_add(1);
        p
    }
    fn valid(&self) -> bool {
        self.limit <= SLOTS
            && self.count <= SLOTS
            && (self.slots.is_empty() || self.slots.len() == SLOTS)
            && self.interval[1].wrapping_sub(self.interval[0]) != -1
            && finite(&self.center)
            && finite(&self.spread)
            && finite(&self.initial)
            && finite(&[self.approach, self.terminal, self.drift, self.jitter])
            && self.slots.iter().all(|p| {
                finite(&p.position)
                    && finite(&p.velocity)
                    && finite(&p.offset)
                    && finite(&[p.alpha, p.drift])
            })
    }
    // 45D960: one new slot per step, no wind, lifetime, jitter or fade.
    fn prewarm(&mut self, steps: usize, rng: &mut Random, serial: &mut u32) {
        if self.slots.is_empty() {
            return;
        }
        for _ in 0..steps {
            if self.count < self.limit {
                self.count += 1;
            }
            for i in 0..self.slots.len() {
                let p = &mut self.slots[i];
                p.active |= i < self.count;
                if !p.active {
                    continue;
                }
                for axis in 0..3 {
                    p.position[axis] += p.velocity[axis];
                }
                if p.position[1] > 720. {
                    self.slots[i] = self.spawn(rng, serial);
                    continue;
                }
                p.velocity[1] += (self.terminal - p.velocity[1]) * self.approach;
            }
        }
    }
    // 45F5E0: decreasing the launch count does not clear already active
    // records beyond it. They still advance and may consume random draws.
    fn tick(&mut self, wind: [f32; 3], rng: &mut Random, clock: u32, serial: &mut u32) {
        if self.slots.is_empty() {
            return;
        }
        if self.count < self.limit {
            self.timer = self.timer.wrapping_add(1);
            if self.timer >= self.next {
                self.count += 1;
                self.timer = 0;
                self.next = range(rng, clock, self.interval);
            }
        } else {
            self.count = self.limit;
        }
        for i in 0..self.slots.len() {
            let p = &mut self.slots[i];
            p.active |= i < self.count;
            if !p.active {
                continue;
            }
            for k in 0..3 {
                p.position[k] += p.velocity[k] + p.offset[k];
            }
            if p.position[1] > 720. || p.life <= 0 {
                if p.alpha <= 0. {
                    self.slots[i] = self.spawn(rng, serial);
                    self.count = self.count.saturating_sub(1);
                    continue;
                }
                p.alpha -= 0.1;
            }
            p.life = p.life.wrapping_sub(1);
            p.velocity[1] += (self.terminal - p.velocity[1]) * self.approach;
            if self.jitter != 0. {
                let scale = self.jitter * p.velocity[1];
                p.velocity[0] = (2. * unit(rng) - 1.) * scale;
                p.velocity[2] = (2. * unit(rng) - 1.) * scale;
                p.velocity[1] += (2. * unit(rng) - 1.) * scale;
            }
            // 45DBF0 takes one scalar draw shared by all three components.
            let weight = (unit(rng) + 0.5) * p.drift;
            for (offset, w) in p.offset.iter_mut().zip(wind) {
                *offset += (w * weight - *offset) * 0.1;
            }
        }
    }
}

impl Emitters {
    pub(in crate::pajamas) fn valid(&self) -> bool {
        self.list.len() <= MAX_EMITTERS
            && finite(&self.wind)
            && self.list.iter().all(Emitter::valid)
    }
    pub(in crate::pajamas) fn clear(&mut self) {
        // 45E750 clears the linked lists, not 59C690's serial.
        self.list.clear();
    }
    // 412683 copies into a zeroed 0xc0 record, 45D700 installs it at +4.
    pub(in crate::pajamas) fn register(&mut self, a: &[i32], file: String) -> Result<()> {
        ensure!(a.len() == 13, "malformed PJ emitter");
        let incoming = Emitter {
            id: a[0],
            file,
            limit: a[2].clamp(0, SLOTS as i32) as usize,
            center: [a[3], a[4], a[5]].map(|v| v as f32),
            spread: [a[6], a[7], a[8]].map(|v| v as f32),
            initial: [0.; 3],
            approach: (a[9] as f64 / 1000.) as f32,
            terminal: (a[10] as f64 / 1000.) as f32,
            drift: (a[11] as f64 / 1000.) as f32,
            jitter: (a[12] as f64 / 1000.) as f32,
            interval: [0; 2],
            next: 1,
            timer: 0,
            count: 0,
            slots: Vec::new(),
        };
        if let Some(current) = self.list.iter_mut().find(|e| e.id == a[0]) {
            *current = incoming;
        } else {
            ensure!(self.list.len() < MAX_EMITTERS, "PJ emitter memory budget");
            self.list.push(incoming);
        }
        Ok(())
    }
    pub(in crate::pajamas) fn configure(
        &mut self,
        a: &[i32],
        rng: &mut Random,
        clock: u32,
    ) -> Result<()> {
        ensure!(a.len() == 5, "malformed PJ emitter control");
        let Some(e) = self.list.iter_mut().find(|e| e.id == a[0]) else {
            return Ok(());
        };
        match a[1] {
            1 => {
                ensure!(
                    a[3].wrapping_sub(a[2]) != -1,
                    "zero PJ emission interval range"
                );
                e.interval = [a[2], a[3]];
                e.next = range(rng, clock, e.interval);
            }
            2 => e.initial = [a[2], a[3], a[4]].map(|v| (v as f64 / 1000.) as f32),
            _ => {} // 45DABB returns false; 412AD4 discards that status.
        }
        Ok(())
    }
    pub(in crate::pajamas) fn start(&mut self, steps: i32, rng: &mut Random) -> Result<()> {
        // 45D910 initializes 1024 records once, including inactive ones.
        for e in &mut self.list {
            if e.slots.is_empty() {
                e.slots = (0..SLOTS).map(|_| e.spawn(rng, &mut self.serial)).collect();
                e.count = 0;
                e.next = 1;
                e.timer = 0;
            }
        }
        self.wind_timer = 0;
        self.prewarm(steps, rng)
    }
    pub(in crate::pajamas) fn prewarm(&mut self, steps: i32, rng: &mut Random) -> Result<()> {
        let steps = steps.max(0) as usize;
        let active = self.list.iter().filter(|e| !e.slots.is_empty()).count();
        ensure!(
            steps.saturating_mul(active) <= 65536,
            "PJ emitter prewarm budget"
        );
        for e in &mut self.list {
            e.prewarm(steps, rng, &mut self.serial);
        }
        Ok(())
    }
    pub(in crate::pajamas) fn tick(
        &mut self,
        vectors: [[f32; 3]; 3],
        rng: &mut Random,
        clock: u32,
    ) {
        if self.list.is_empty() {
            return;
        }
        if self.wind_timer == 0 {
            self.wind = std::array::from_fn(|i| {
                vectors[1][i] + (vectors[0][i] - vectors[1][i]) * unit(rng)
            });
            self.wind_timer = range(rng, clock, [9, 98]) as u32;
        } else {
            self.wind_timer -= 1;
        }
        for e in &mut self.list {
            e.tick(self.wind, rng, clock, &mut self.serial);
        }
    }
    pub(in crate::pajamas) fn visible(&self) -> impl Iterator<Item = (&str, &Particle)> {
        self.list.iter().flat_map(|e| {
            e.slots
                .iter()
                .take(e.count)
                .filter(|p| p.active)
                .map(move |p| (e.file.as_str(), p))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn emitter(y: i32) -> Result<Emitters> {
        let mut list = Emitters::default();
        list.register(
            &[9, 1, 3, 10, y, 20, 0, 0, 0, 500, 4000, 0, 0],
            "flake.epa".into(),
        )?;
        Ok(list)
    }
    #[test]
    fn field_activation_consumes_seven_draws_per_reserved_slot_in_order() -> Result<()> {
        let mut list = Emitters::default();
        let mut rng = (1, 1);
        list.register(
            &[7, 1, 5000, 0, 0, 0, 32768, 32768, 32768, 0, 0, 1000, 0],
            "a.epa".into(),
        )?;
        list.configure(&[7, 2, 1000, 2000, -1000], &mut rng, 0)?;
        list.start(0, &mut rng)?;
        assert_eq!(rng, (0x501dac01, 1));
        assert_eq!(list.visible().count(), 0);
        let e = &list.list[0];
        assert_eq!((e.limit, e.slots.len()), (1024, 1024));
        let p = &e.slots[0];
        assert_eq!(p.position, [-16343., 2083., -10050.]);
        assert_eq!(
            p.velocity,
            [
                0.5 + 26500. / 32768.,
                1. + 19169. / 16384.,
                -0.5 - 15724. / 32768.
            ]
        );
        assert_eq!(p.drift, 0.5 + 11478. / 32768.);
        assert_eq!((p.serial, p.life), (0, 600));
        list.start(0, &mut rng)?;
        assert_eq!(rng, (0x501dac01, 1));
        assert_eq!(list.serial, 1024);
        Ok(())
    }
    #[test]
    fn prewarm_advances_fall_without_aging_or_regular_wind_draws() -> Result<()> {
        let mut list = emitter(0)?;
        let mut rng = (1, 1);
        list.start(2, &mut rng)?;
        assert_eq!(rng, (0x501dac01, 1));
        let visible = list.visible().collect::<Vec<_>>();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].1.position, [10., 2., 20.]);
        assert_eq!(visible[1].1.position, [10., 0., 20.]);
        assert_eq!(visible[0].1.life, 600);
        list.tick([[0.; 3]; 3], &mut rng, 200);
        let (_, first) = list.visible().next().unwrap();
        assert_eq!(first.position, [10., 5., 20.]);
        assert_eq!(first.life, 599);
        assert_eq!(list.visible().count(), 3);
        assert_eq!(rng.1, 3);
        Ok(())
    }
    #[test]
    fn live_emission_interval_and_wind_resume_from_serialized_slots() -> Result<()> {
        let mut list = emitter(0)?;
        let mut rng = (1, 1);
        list.start(0, &mut rng)?;
        list.configure(&[9, 1, 3, 3, 0], &mut rng, 0)?;
        let winds = [[1., 2., 3.], [1., 2., 3.], [0.; 3]];
        for clock in 1..=2 {
            list.tick(winds, &mut rng, clock);
        }
        assert_eq!(list.visible().count(), 0);
        list.tick(winds, &mut rng, 3);
        assert_eq!(list.visible().count(), 1);
        assert_eq!(list.wind, [1., 2., 3.]);
        let mut copy: Emitters = serde_json::from_slice(&serde_json::to_vec(&list)?)?;
        let mut next = rng;
        assert!(copy.valid());
        for clock in 4..=9 {
            list.tick(winds, &mut rng, clock);
            copy.tick(winds, &mut next, clock);
        }
        assert_eq!(list.visible().count(), 3);
        assert_eq!(rng, next);
        assert_eq!(serde_json::to_vec(&list)?, serde_json::to_vec(&copy)?);
        Ok(())
    }
    #[test]
    fn prewarm_recycles_at_floor_while_live_particles_fade_first() -> Result<()> {
        let mut list = emitter(721)?;
        let mut rng = (1, 1);
        list.start(1, &mut rng)?;
        assert_eq!(list.visible().count(), 0);
        assert_eq!(list.serial, 1025);
        list.tick([[0.; 3]; 3], &mut rng, 1);
        let p = list.visible().next().unwrap().1;
        assert_eq!((p.serial, p.alpha), (1024, 0.9));
        list.clear();
        assert_eq!(list.visible().count(), 0);
        assert_eq!(list.serial, 1025);
        Ok(())
    }
}
