use crysirror_formats_arc::rugp::vorbis::*;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let setups = Setups::find(&std::fs::read(&args[1]).unwrap()).unwrap();
    let data = std::fs::read(&args[2]).unwrap();
    let (mut at, mut n, mut bad) = (0, 0, 0);
    while at < data.len() {
        let place = u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        let len = u64::from_le_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
        let d = &data[at + 16..][..len];
        at += 16 + len;
        match optimized_to_ogg(d, &setups) {
            Ok(own) => std::fs::write(format!("{}/{place}.ogg", args[3]), own).unwrap(),
            Err(e) => { bad += 1; println!("{place}: {e:#}") }
        }
        n += 1;
    }
    println!("{n} sounds, {bad} bad");
}
