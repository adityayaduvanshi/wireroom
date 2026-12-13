//! Tuning aid: reads `source_country<TAB>title<TAB>summary` lines on stdin and prints where the
//! gazetteer places each one.
//!
//! `cargo run -p wireroom-geo --example locate < headlines.tsv`
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::io::BufRead;
use std::path::Path;

use wireroom_core::CountryCode;
use wireroom_geo::{Gazetteer, Thresholds};

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy");
    let taxonomy = wireroom_config::load_taxonomy(&root).expect("taxonomy");
    let centroids: Vec<_> = taxonomy
        .data()
        .countries
        .iter()
        .map(|c| (c.code.clone(), c.centroid))
        .collect();
    let g = Gazetteer::load(&root.join("gazetteer"), &centroids, Thresholds::default())
        .expect("gazetteer");
    let (mut total, mut placed) = (0, 0);
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("stdin");
        let mut parts = line.split('\t');
        let source = parts.next().and_then(|c| CountryCode::parse(c).ok());
        let title = parts.next().unwrap_or_default();
        let summary = parts.next().filter(|s| !s.is_empty());
        total += 1;
        match g.locate(title, summary, source.as_ref(), title) {
            Some(p) => {
                placed += 1;
                let place = p
                    .city
                    .map(|c| c.name)
                    .or_else(|| p.state.map(|s| s.as_str().to_owned()))
                    .unwrap_or_default();
                println!(
                    "{:?}\t{}\t{place}\t[{}]\t{title}",
                    p.precision,
                    p.country.as_str(),
                    p.evidence
                );
            }
            None => println!("-\t\t\t\t{title}"),
        }
    }
    eprintln!("placed {placed}/{total}");
}
