use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).unwrap();
    let every: usize = args[3].parse().unwrap();
    let (mut at, mut n, mut bad, mut good, mut odd) = (0, 0, 0, 0, 0);
    while at < data.len() {
        let u = |i: usize| u32::from_le_bytes(data[at + i * 4..][..4].try_into().unwrap());
        let (kind, place, part, w, h, len) = (u(0), u(1), u(2) & 0xffff, u(3), u(4), u(5) as usize);
        let rows = u(2) >> 16;
        let d = &data[at + 24..][..len];
        at += 24 + len;
        use crysirror_image::rip::*;
        let (w16, info) = (d[..4].try_into().unwrap(), [0, 0, 0, d[0] >> 1 & 1, d[1], d[2], d[3]]);
        let d = &d[4..];
        let msb = w16_flag(w16);
        let r = if msb {
            Packing::parse(info).and_then(|p| if kind & 15 == 2 { predicted(d, w, h, p) } else { predicted_transparent(d, w, h, p) })
        } else {
            Following::parse(w16).and_then(|own| match kind & 15 {
                2 => followed(d, w, h, own),
                3 => followed_transparent(d, w, h, own, None),
                _ => followed_transparent(d, w, h, own, Some(rows)),
            })
        };
        match r {
            Ok(p) => {
                good += 1;
                if n % every == 0 || kind == 99 {
                    let mut f = std::fs::File::create(format!("{}/{kind}_{place}_{part}.pam", args[2])).unwrap();
                    write!(f, "P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n").unwrap();
                    f.write_all(&p).unwrap();
                }
            }
            Err(e) => { bad += 1; if bad < 12 { println!("{kind} {place} {part} {w}x{h}: {e:#}"); } }
        }
        n += 1;
        odd += 0;
    }
    println!("good {good} bad {bad} {odd}");
}

fn w16_flag(own: [u8; 4]) -> bool { std::env::args().nth(4).is_some() && own[0] & 8 == 0 }
