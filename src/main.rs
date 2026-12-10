//! Fetches Strathfield 2-bed 2-bath rentals from the Domain API and appends one snapshot per
//! listing to a SQLite file. A run writes nothing unless every page was fetched.
//!
//! Usage: rentals <db-path>
//! The API key comes from $CREDENTIALS_DIRECTORY/domain-api-key (systemd), else $DOMAIN_API_KEY.

use std::{env, error::Error, fs};

use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::json;

const PAGE_SIZE: usize = 100;
// Domain stops paging at 1000 results; Strathfield has far fewer, so hitting this means a bug.
const MAX_PAGES: usize = 10;

#[derive(Deserialize)]
#[serde(tag = "type")]
enum SearchResult {
    PropertyListing { listing: Box<Listing> },
    Project { listings: Vec<Listing> },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    id: i64,
    price_details: Option<PriceDetails>,
    property_details: PropertyDetails,
    date_listed: Option<String>,
    status: Option<String>,
    listing_slug: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceDetails {
    display_price: Option<String>,
    price: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PropertyDetails {
    // Unconfirmed field: check at Domain signup. Without it, relists match on the address key.
    property_id: Option<String>,
    property_type: Option<String>,
    bedrooms: Option<f64>,
    bathrooms: Option<f64>,
    carspaces: Option<i64>,
    unit_number: Option<String>,
    street_number: Option<String>,
    street: Option<String>,
    postcode: Option<String>,
    displayable_address: Option<String>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let db_path = env::args().nth(1).ok_or("usage: rentals <db-path>")?;
    let listings = fetch_all(&api_key()?)?;
    let n = save(&mut Connection::open(db_path)?, &listings)?;
    println!("saved {n} listings");
    Ok(())
}

fn api_key() -> Result<String, Box<dyn Error>> {
    if let Ok(dir) = env::var("CREDENTIALS_DIRECTORY") {
        return Ok(fs::read_to_string(format!("{dir}/domain-api-key"))?.trim().to_string());
    }
    Ok(env::var("DOMAIN_API_KEY").map_err(|_| "no API key: set DOMAIN_API_KEY")?)
}

fn fetch_all(key: &str) -> Result<Vec<Listing>, Box<dyn Error>> {
    let base = env::var("DOMAIN_API_URL").unwrap_or("https://api.domain.com.au".into());
    let url = format!("{base}/v1/listings/residential/_search");
    let mut listings = Vec::new();
    for page in 1..=MAX_PAGES {
        let body = json!({
            "listingType": "Rent",
            "propertyTypes": ["ApartmentUnitFlat", "Townhouse"],
            "minBedrooms": 2,
            "maxBedrooms": 2,
            "minBathrooms": 2,
            "maxBathrooms": 2,
            "locations": [{
                "state": "NSW",
                "suburb": "Strathfield",
                "postCode": "2135",
                "includeSurroundingSuburbs": false,
            }],
            "pageSize": PAGE_SIZE,
            "pageNumber": page,
        });
        let results: Vec<SearchResult> = ureq::post(&url)
            .header("X-Api-Key", key)
            .send_json(&body)?
            .body_mut()
            .read_json()?;
        let count = results.len();
        for result in results {
            match result {
                SearchResult::PropertyListing { listing } => listings.push(*listing),
                SearchResult::Project { listings: l } => listings.extend(l),
            }
        }
        if count < PAGE_SIZE {
            return Ok(listings);
        }
    }
    Err(format!("more than {MAX_PAGES} pages").into())
}

fn save(db: &mut Connection, listings: &[Listing]) -> Result<usize, Box<dyn Error>> {
    db.execute_batch(include_str!("schema.sql"))?;
    let tx = db.transaction()?;
    // Server-side filters should already do this; keep the comparables clean if they don't.
    let matching: Vec<_> = listings
        .iter()
        .filter(|l| {
            let d = &l.property_details;
            d.bedrooms == Some(2.0)
                && d.bathrooms == Some(2.0)
                && d.postcode.as_deref() == Some("2135")
        })
        .collect();
    // An empty run would mark every listing off market; treat it as a failed fetch instead.
    if matching.is_empty() {
        return Err(format!("0 of {} fetched listings matched; wrote nothing", listings.len()).into());
    }
    tx.execute("INSERT INTO runs (listing_count) VALUES (?1)", [matching.len() as i64])?;
    let run_id = tx.last_insert_rowid();
    for l in &matching {
        let d = &l.property_details;
        let key = d.property_id.clone().unwrap_or_else(|| {
            [&d.unit_number, &d.street_number, &d.street, &d.postcode]
                .map(|p| p.as_deref().unwrap_or("").trim().to_lowercase())
                .join("|")
        });
        tx.execute(
            "INSERT INTO addresses (key, display, unit, street_number, street, postcode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (key) DO NOTHING",
            params![
                key,
                d.displayable_address.as_deref().unwrap_or(&key),
                d.unit_number,
                d.street_number,
                d.street,
                d.postcode
            ],
        )?;
        let address_id: i64 =
            tx.query_row("SELECT id FROM addresses WHERE key = ?1", [&key], |r| r.get(0))?;
        // address_id is left alone on conflict, so a relist merged by hand stays merged.
        tx.execute(
            "INSERT INTO listings (id, address_id, property_type, bedrooms, bathrooms, carspaces, date_listed, url)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET
               property_type = excluded.property_type,
               carspaces = excluded.carspaces,
               date_listed = coalesce(excluded.date_listed, date_listed),
               url = excluded.url",
            params![
                l.id,
                address_id,
                d.property_type,
                d.bedrooms.map(|b| b as i64),
                d.bathrooms.map(|b| b as i64),
                d.carspaces,
                l.date_listed,
                l.listing_slug.as_ref().map(|s| format!("https://www.domain.com.au/{s}")),
            ],
        )?;
        let display_price = l.price_details.as_ref().and_then(|p| p.display_price.clone());
        let price = display_price
            .as_deref()
            .and_then(weekly_rent)
            .or(l.price_details.as_ref().and_then(|p| p.price));
        tx.execute(
            "INSERT INTO snapshots (run_id, listing_id, price, display_price, status)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![run_id, l.id, price, display_price, l.status],
        )?;
    }
    tx.commit()?;
    Ok(matching.len())
}

/// "$750 per week" -> 750, "$3,250 pcm" -> 750. The first amount wins in a range.
/// Any weekly word wins, so "$750 pw, 12 month lease" stays weekly.
fn weekly_rent(display: &str) -> Option<i64> {
    let after = display[display.find('$')? + 1..].trim_start();
    let digits: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(|c| *c != ',')
        .collect();
    let amount: i64 = digits.parse().ok()?;
    let lower = display.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["week", "pw", "p/w", "p.w", "wk"]) {
        Some(amount)
    } else if has(&["month", "pcm", "p.c.m", "mth"]) {
        Some(amount * 12 / 52)
    } else if has(&["fortnight"]) {
        Some(amount / 2)
    } else {
        Some(amount)
    }
}

#[cfg(test)]
mod tests {
    use super::weekly_rent;

    #[test]
    fn parses_display_prices() {
        assert_eq!(weekly_rent("$750 per week"), Some(750));
        assert_eq!(weekly_rent("$750pw"), Some(750));
        assert_eq!(weekly_rent("From $700 - $750 per week"), Some(700));
        assert_eq!(weekly_rent("$1,050/wk"), Some(1050));
        assert_eq!(weekly_rent("$3,250 per month"), Some(750));
        assert_eq!(weekly_rent("$3250 p.c.m."), Some(750));
        assert_eq!(weekly_rent("$1,500 per fortnight"), Some(750));
        assert_eq!(weekly_rent("$ 750 per week"), Some(750));
        assert_eq!(weekly_rent("$750 per week - 12 month lease"), Some(750));
        assert_eq!(weekly_rent("$750 pw (6 months min)"), Some(750));
        assert_eq!(weekly_rent("$750 per week / $3,259 per month"), Some(750));
        assert_eq!(weekly_rent("Contact agent"), None);
        assert_eq!(weekly_rent("$ TBA"), None);
    }
}
