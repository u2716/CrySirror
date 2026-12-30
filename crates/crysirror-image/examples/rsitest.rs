use crysirror_image::rip::blocks::*;
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).unwrap();
    let (mut at, mut n, mut bad) = (0, 0, 0);
    let mut last: Vec<u8> = vec![];
    let t = std::time::Instant::now();
    while at < data.len() {
        let u = |i: usize| u32::from_le_bytes(data[at + i * 4..][..4].try_into().unwrap());
        let (movie, i, key, kind, long, len) = (u(0), u(1), u(2), u(3), u(4), u(5) as usize);
        let d = &data[at + 24..][..len];
        at += 24 + len;
        let depth = [kind & 7, kind >> 3 & 7, kind >> 6 & 7].map(|n| n as u8 + 1);
        let own = Blocks { depth, long: long as u16 };
        let r = if key & 1 != 0 { whole(d, 1280, 720, own).map(|own| last = own) } else { change(d, &mut last, 1280, 720, own) };
        if let Err(e) = r { bad += 1; if bad < 10 { println!("{movie} {i} {key} {kind:x}: {e:#}"); } }
        let show: Vec<u32> = args[3].split(',').map(|n| n.parse().unwrap()).collect();
        if show.contains(&n) {
            let mut f = std::fs::File::create(format!("{}/{movie}_{i}.pam", args[2])).unwrap();
            write!(f, "P7\nWIDTH 1280\nHEIGHT 720\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n").unwrap();
            f.write_all(&last).unwrap();
        }
        n += 1;
    }
    println!("{n} frames, {bad} bad, {:?}", t.elapsed());
}
