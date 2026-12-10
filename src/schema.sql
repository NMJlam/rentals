-- Only runs that fetched every page are written, so the latest run is the live market.
CREATE TABLE IF NOT EXISTS runs (
    id INTEGER PRIMARY KEY,
    fetched_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    listing_count INTEGER NOT NULL
);

-- One row per property. A relist is a second listing on the same address.
CREATE TABLE IF NOT EXISTS addresses (
    id INTEGER PRIMARY KEY,
    -- Domain's property ID when it sends one, else "unit|number|street|postcode" lowercased.
    key TEXT NOT NULL UNIQUE,
    display TEXT NOT NULL,
    unit TEXT,
    street_number TEXT,
    street TEXT,
    postcode TEXT
);

CREATE TABLE IF NOT EXISTS listings (
    id INTEGER PRIMARY KEY, -- Domain's listing ID
    address_id INTEGER NOT NULL REFERENCES addresses (id),
    property_type TEXT,
    bedrooms INTEGER,
    bathrooms INTEGER,
    carspaces INTEGER,
    date_listed TEXT, -- NULL when Domain doesn't send one
    url TEXT
);

-- Append-only: one row per listing per successful run. Off market means missing from the latest run.
CREATE TABLE IF NOT EXISTS snapshots (
    run_id INTEGER NOT NULL REFERENCES runs (id),
    listing_id INTEGER NOT NULL REFERENCES listings (id),
    price INTEGER, -- weekly rent parsed from display_price; NULL when it names no amount
    display_price TEXT,
    status TEXT,
    PRIMARY KEY (run_id, listing_id)
);

CREATE TRIGGER IF NOT EXISTS snapshots_no_update BEFORE UPDATE ON snapshots
BEGIN
    SELECT RAISE(ABORT, 'snapshots are append-only');
END;

CREATE TRIGGER IF NOT EXISTS snapshots_no_delete BEFORE DELETE ON snapshots
BEGIN
    SELECT RAISE(ABORT, 'snapshots are append-only');
END;
