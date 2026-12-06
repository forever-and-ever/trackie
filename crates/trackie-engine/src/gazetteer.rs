use std::collections::HashMap;
use std::fs::{File, create_dir_all};
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use tempfile::NamedTempFile;
use unicode_normalization::{UnicodeNormalization as _, char::is_combining_mark};
use ureq::Agent;
use zip::ZipArchive;

use crate::radar::USER_AGENT;

const ARCHIVE: &str = "cities500.zip";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub longitude: f64,
    pub latitude: f64,
}

struct City {
    place: Place,
    country: String,
    admin: String,
}

pub struct Gazetteer {
    names: HashMap<String, Vec<usize>>,
    cities: Vec<City>,
    countries: HashMap<String, &'static str>,
    admins: HashMap<&'static str, [String; 2]>,
}

impl Gazetteer {
    pub fn open(cache: &Path) -> Result<Self> {
        let path = cache.join(ARCHIVE);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => fetch(cache, &path)?,
            Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
        };
        Self::read(BufReader::new(
            ZipArchive::new(file)?.by_name("cities500.txt")?,
        ))
        .with_context(|| format!("read {}", path.display()))
    }

    fn read(rows: impl BufRead) -> Result<Self> {
        let countries = include_str!("../data/countries.tsv")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| {
                let mut columns = line.split('\t');
                let iso = columns.next()?;
                let iso3 = columns.next()?;
                let name = columns.next()?;
                Some([(key(iso), iso), (key(iso3), iso), (key(name), iso)])
            })
            .flatten()
            .collect();
        let admins = include_str!("../data/regions.tsv")
            .lines()
            .filter_map(|line| {
                let mut columns = line.split('\t');
                Some((
                    columns.next()?,
                    [key(columns.next()?), key(columns.next()?)],
                ))
            })
            .collect();
        let mut gazetteer = Self {
            names: HashMap::new(),
            cities: Vec::new(),
            countries,
            admins,
        };
        for row in rows.lines() {
            let row = row?;
            let mut columns = row.split('\t');
            let [
                _,
                name,
                ascii,
                alternate,
                latitude,
                longitude,
                _,
                _,
                country,
                _,
                admin,
            ] = std::array::from_fn(|_| columns.next().unwrap_or_default());
            let latitude: f64 = latitude.parse().context("invalid GeoNames latitude")?;
            let longitude: f64 = longitude.parse().context("invalid GeoNames longitude")?;
            ensure!(
                longitude.abs() <= 180.0 && latitude.abs() <= 90.0,
                "invalid GeoNames coordinates"
            );
            let index = gazetteer.cities.len();
            gazetteer.cities.push(City {
                place: Place {
                    longitude,
                    latitude,
                },
                country: country.to_owned(),
                admin: admin.to_owned(),
            });
            for name in [name, ascii].into_iter().chain(alternate.split(',')) {
                let name = key(name);
                if !name.is_empty() {
                    let entries = gazetteer.names.entry(name).or_default();
                    if entries.last() != Some(&index) {
                        entries.push(index);
                    }
                }
            }
        }
        ensure!(!gazetteer.cities.is_empty(), "empty GeoNames place archive");
        Ok(gazetteer)
    }

    pub fn locate(&self, place: &str) -> Option<Place> {
        self.qualified(place).or_else(|| {
            // USPS names a facility by its city, the region's code and then its kind, with
            // no comma: "KEARNY NJ DISTRIBUTION CENTER".
            let words: Vec<_> = place.split_whitespace().collect();
            (1..words.len())
                .filter(|&at| {
                    words[at].len() == 2 && words[at].bytes().all(|byte| byte.is_ascii_uppercase())
                })
                .find_map(|at| self.qualified(&format!("{}, {}", words[..at].join(" "), words[at])))
        })
    }

    /// A place written as its name and then, after commas, the regions that hold it.
    fn qualified(&self, place: &str) -> Option<Place> {
        let mut parts = place.split(',');
        let name = key(parts.next()?);
        let qualifiers: Vec<_> = parts
            .map(|part| {
                // USPS writes "TX 75601"; the postcode names no region.
                let part = part.trim();
                key(match part.rsplit_once(' ') {
                    Some((region, postcode))
                        if postcode
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || byte == b'-') =>
                    {
                        region
                    }
                    _ => part,
                })
            })
            .filter(|part| !part.is_empty())
            .collect();
        let country = qualifiers
            .last()
            .and_then(|country| self.countries.get(country));
        let mut matches = self
            .names
            .get(&name)?
            .iter()
            .map(|index| &self.cities[*index])
            .filter(|city| {
                if let (Some(country), Some((_, region))) = (country, qualifiers.split_last())
                    && *country == city.country
                    && region.iter().all(|part| self.in_region(city, part))
                {
                    return true;
                }
                qualifiers.iter().all(|part| self.in_region(city, part))
            });
        let best = matches.next()?;
        matches.next().is_none().then_some(best.place)
    }

    fn in_region(&self, city: &City, region: &str) -> bool {
        let code = format!("{}.{}", city.country, city.admin);
        region == key(&city.admin)
            || self
                .admins
                .get(code.as_str())
                .is_some_and(|names| names.iter().any(|name| name == region))
            || (city.country == "CA" && canadian_region(&city.admin) == Some(region))
    }
}

fn key(value: &str) -> String {
    value
        .nfkd()
        .filter(|character| !is_combining_mark(*character) && character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn canadian_region(admin: &str) -> Option<&'static str> {
    Some(match admin {
        "01" => "ab",
        "02" => "bc",
        "03" => "mb",
        "04" => "nb",
        "05" => "nl",
        "07" => "ns",
        "08" => "on",
        "09" => "pe",
        "10" => "qc",
        "11" => "sk",
        "12" => "yt",
        "13" => "nt",
        "14" => "nu",
        _ => return None,
    })
}

fn fetch(cache: &Path, path: &Path) -> Result<File> {
    const LIMIT: u64 = 32_000_000;
    let agent: Agent = Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .into();
    let mut response = agent
        .get("https://download.geonames.org/export/dump/cities500.zip")
        .call()
        .context("download GeoNames place archive")?;
    create_dir_all(cache)?;
    let mut staging = NamedTempFile::new_in(cache)?;
    let bytes = io::copy(
        &mut response.body_mut().with_config().limit(LIMIT).reader(),
        &mut staging,
    )?;
    if bytes == 0 {
        bail!("empty GeoNames download");
    }
    let mut archive = ZipArchive::new(staging.reopen()?).context("invalid GeoNames archive")?;
    ensure!(
        archive.by_name("cities500.txt")?.size() > 0,
        "empty GeoNames place index"
    );
    match staging.persist_noclobber(path) {
        Ok(file) => Ok(file),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(File::open(path)?),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_qualified_hubs_without_guessing_at_ambiguous_names() {
        let cities = "\
1\tLongview\tLongview\t\t32.5007\t-94.7405\tP\tPPLA2\tUS\t\tTX\n\
2\tLongview\tLongview\t\t46.1382\t-122.9382\tP\tPPL\tUS\t\tWA\n\
3\tKöln\tKoeln\tCologne\t50.9333\t6.9500\tP\tPPLA2\tDE\t\t07\n";
        let gazetteer = Gazetteer::read(cities.as_bytes()).expect("gazetteer fixture");
        assert_eq!(gazetteer.locate("Longview"), None);
        assert_eq!(gazetteer.locate("Longview, US"), None);
        assert_eq!(
            gazetteer.locate("Longview, TX, United States"),
            Some(Place {
                latitude: 32.5007,
                longitude: -94.7405
            })
        );
        assert_eq!(
            gazetteer.locate("LONGVIEW, TX 75601"),
            gazetteer.locate("Longview, TX")
        );
        assert_eq!(
            gazetteer.locate("LONGVIEW TX DISTRIBUTION CENTER"),
            gazetteer.locate("Longview, TX")
        );
        assert_eq!(gazetteer.locate("LONGVIEW DISTRIBUTION CENTER"), None);
        assert_eq!(
            gazetteer.locate("Longview, WA"),
            Some(Place {
                latitude: 46.1382,
                longitude: -122.9382
            })
        );
        assert_eq!(
            gazetteer.locate("Cologne, Germany"),
            gazetteer.locate("Köln, DE")
        );
        assert!(gazetteer.locate("Cologne, Germany").is_some());
        assert_eq!(gazetteer.locate("Longview, Germany"), None);
    }
}
