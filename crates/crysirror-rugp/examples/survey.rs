fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let file = args.next().expect("archive");
    crysirror_rugp::survey::survey(file.as_ref(), &args.next().unwrap_or_default())
}
