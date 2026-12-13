#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::OnceLock;

use super::*;

fn gazetteer() -> &'static Gazetteer {
    static G: OnceLock<Gazetteer> = OnceLock::new();
    G.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy");
        let taxonomy = wireroom_config::load_taxonomy(&root).unwrap();
        let centroids: Vec<_> = taxonomy
            .data()
            .countries
            .iter()
            .map(|c| (c.code.clone(), c.centroid))
            .collect();
        Gazetteer::load(&root.join("gazetteer"), &centroids, Thresholds::default()).unwrap()
    })
}

fn at(title: &str, summary: Option<&str>, source: &str) -> Option<(String, Precision, String)> {
    let source = CountryCode::parse(source).unwrap();
    gazetteer()
        .locate(title, summary, Some(&source), title)
        .map(|p| {
            let place = p
                .city
                .as_ref()
                .map(|c| c.name.clone())
                .or_else(|| p.state.as_ref().map(|s| s.as_str().to_owned()))
                .unwrap_or_default();
            (p.country.as_str().to_owned(), p.precision, place)
        })
}

fn country(title: &str, source: &str) -> Option<String> {
    at(title, None, source).map(|(c, _, _)| c)
}

#[test]
fn loads_a_large_gazetteer() {
    let g = gazetteer();
    assert!(g.cities() > 25_000, "{}", g.cities());
    assert!(g.names() > 60_000, "{}", g.names());
}

#[test]
fn cities_beat_countries_and_carry_subdivisions() {
    assert_eq!(
        at("Russian missiles hit Kyiv overnight", None, "GB"),
        Some(("UA".into(), Precision::City, "Kyiv".into()))
    );
    let (c, p, place) = at("Heavy rain floods streets in Mumbai", None, "GB").unwrap();
    assert_eq!(
        (c.as_str(), p, place.as_str()),
        ("IN", Precision::City, "Mumbai")
    );
    let mumbai = gazetteer().locate("Mumbai rains", None, None, "x").unwrap();
    assert_eq!(mumbai.state.unwrap().as_str(), "IN-MH");
}

#[test]
fn multilingual_names() {
    assert_eq!(country("Ракетный удар по Киеву", "RU"), Some("UA".into()));
    assert_eq!(
        country("Explosionen in Kiew gemeldet", "DE"),
        Some("UA".into())
    );
    assert_eq!(
        country("La France et l'Allemagne signent un accord", "FR"),
        Some("FR".into())
    );
    assert_eq!(country("東京で大雪", "JP"), Some("JP".into()));
    assert_eq!(
        country("Former name: Bombay stock exchange rallies", "GB"),
        Some("IN".into())
    );
}

#[test]
fn demonyms_and_short_forms() {
    assert_eq!(
        country("Ukrainian drones target refinery", "GB"),
        Some("UA".into())
    );
    assert_eq!(country("UK inflation falls to 2%", "US"), Some("GB".into()));
    assert_eq!(country("US Senate passes budget", "GB"), Some("US".into()));
    // Lower-case "us" is a pronoun, not the United States.
    assert_eq!(country("Join us for the weekend", "GB"), None);
}

#[test]
fn same_named_cities_prefer_corroboration_then_size() {
    assert_eq!(
        at("Paris climate talks stall", None, "US").map(|(c, ..)| c),
        Some("FR".into())
    );
    // A small home-country city is not enough to beat a world city...
    assert_eq!(
        at("Moscow police chief resigns", None, "US").map(|(c, ..)| c),
        Some("RU".into())
    );
    // ...but corroboration by a country mention wins.
    assert_eq!(
        at(
            "Moscow, Idaho: students mourn",
            Some("The United States town of Moscow held a vigil."),
            "GB"
        )
        .map(|(c, ..)| c),
        Some("US".into())
    );
}

#[test]
fn common_words_and_person_names_are_not_places() {
    assert_eq!(country("Nice weather ahead for the weekend", "GB"), None);
    assert_eq!(
        country("Michael Jackson estate settles lawsuit", "GB"),
        None
    );
    assert_eq!(country("Reading list: best books of the year", "GB"), None);
    assert_eq!(
        country("Chad Smith wins the open", "US"),
        None,
        "Chad is a weak country name"
    );
}

#[test]
fn small_foreign_towns_need_corroboration() {
    // Sale (England) is a stopword; Cork is a city of 200k abroad from a US source.
    assert_eq!(country("Cork prices rise for winemakers", "US"), None);
    assert_eq!(
        country("Cork hospital opens new wing", "IE"),
        Some("IE".into())
    );
}

#[test]
fn a_country_name_means_the_country() {
    let (c, p, _) = at(
        "Shakira en Guatemala 2027: confirman segundo concierto",
        None,
        "MX",
    )
    .unwrap();
    assert_eq!((c.as_str(), p), ("GT", Precision::Country));
    assert_eq!(
        at("Kuwait raises oil output", None, "GB").map(|(_, p, _)| p),
        Some(Precision::Country)
    );
}

#[test]
fn subdivisions() {
    let (c, p, s) = at("Floods in Assam leave thousands homeless", None, "GB").unwrap();
    assert_eq!(
        (c.as_str(), p, s.as_str()),
        ("IN", Precision::State, "IN-AS")
    );
    assert_eq!(
        country("Texas governor signs border bill", "US"),
        Some("US".into())
    );
}

#[test]
fn title_beats_summary() {
    let p = gazetteer()
        .locate(
            "Election results in Kenya",
            Some("Observers from Brazil and Germany were present."),
            None,
            "s",
        )
        .unwrap();
    assert_eq!(p.country.as_str(), "KE");
    assert!(p.in_title);
}

#[test]
fn jitter_is_deterministic_and_bounded() {
    let base = GeoPoint::new(10.0, 20.0).unwrap();
    let a = jitter(base, "seed", 0.1);
    assert_eq!(a, jitter(base, "seed", 0.1));
    assert!((a.lat() - 10.0).abs() <= 0.1 && (a.lon() - 20.0).abs() <= 0.1);
}

#[test]
fn reverse_geocodes_to_the_nearest_city() {
    let g = gazetteer();
    // Just off Tokyo Bay.
    let (city, km) = g
        .nearest_city(GeoPoint::new(35.5, 139.9).unwrap(), 100.0)
        .unwrap();
    assert_eq!(city.country.as_str(), "JP");
    assert!(km < 60.0, "{km}");
    // Across the antimeridian (Fiji).
    let (city, _) = g
        .nearest_city(GeoPoint::new(-17.8, 179.9).unwrap(), 300.0)
        .unwrap();
    assert_eq!(city.country.as_str(), "FJ");
    // Mid-Pacific: nothing within range.
    assert!(
        g.nearest_city(GeoPoint::new(-30.0, -140.0).unwrap(), 200.0)
            .is_none()
    );
}
