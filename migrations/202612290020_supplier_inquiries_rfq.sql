-- Online Supplier Inquiry / RFQ (Request for Quotation) Portal
CREATE TABLE IF NOT EXISTS supplier_inquiries (
    id TEXT PRIMARY KEY NOT NULL,
    rfq_no TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    inquiry_date TEXT NOT NULL,
    deadline_date TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'CLOSED')),
    notes TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_supplier_inquiries_date ON supplier_inquiries(inquiry_date DESC);

CREATE TABLE IF NOT EXISTS supplier_inquiry_items (
    id TEXT PRIMARY KEY NOT NULL,
    inquiry_id TEXT NOT NULL REFERENCES supplier_inquiries(id) ON DELETE CASCADE,
    line_no INTEGER NOT NULL,
    product_id TEXT REFERENCES products(id) ON DELETE SET NULL,
    product_name_snapshot TEXT NOT NULL,
    unit_snapshot TEXT NOT NULL DEFAULT 'PCS',
    requested_qty REAL NOT NULL DEFAULT 1.0,
    item_note TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_supplier_inquiry_items_inq ON supplier_inquiry_items(inquiry_id, line_no);

CREATE TABLE IF NOT EXISTS supplier_inquiry_invites (
    id TEXT PRIMARY KEY NOT NULL,
    inquiry_id TEXT NOT NULL REFERENCES supplier_inquiries(id) ON DELETE CASCADE,
    supplier_id TEXT NOT NULL REFERENCES suppliers(id) ON DELETE CASCADE,
    public_token TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL DEFAULT 'PENDING' CHECK (status IN ('PENDING', 'SUBMITTED')),
    submitted_at TEXT NOT NULL DEFAULT '',
    supplier_pic_name TEXT NOT NULL DEFAULT '',
    supplier_notes TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(inquiry_id, supplier_id)
);
CREATE INDEX IF NOT EXISTS idx_supplier_inquiry_invites_inq ON supplier_inquiry_invites(inquiry_id);
CREATE INDEX IF NOT EXISTS idx_supplier_inquiry_invites_token ON supplier_inquiry_invites(public_token);

CREATE TABLE IF NOT EXISTS supplier_inquiry_responses (
    id TEXT PRIMARY KEY NOT NULL,
    invite_id TEXT NOT NULL REFERENCES supplier_inquiry_invites(id) ON DELETE CASCADE,
    inquiry_item_id TEXT NOT NULL REFERENCES supplier_inquiry_items(id) ON DELETE CASCADE,
    unit_price INTEGER NOT NULL DEFAULT 0,
    bulk_min_qty REAL NOT NULL DEFAULT 0,
    bulk_discount_bps INTEGER NOT NULL DEFAULT 0,
    bulk_discount_amount INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    UNIQUE(invite_id, inquiry_item_id)
);
CREATE INDEX IF NOT EXISTS idx_supplier_inquiry_responses_invite ON supplier_inquiry_responses(invite_id);
