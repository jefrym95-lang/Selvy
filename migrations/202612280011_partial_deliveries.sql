-- Migration 0011: Partial Delivery Orders (Surat Jalan Parsial / Pengiriman Bertahap)
CREATE TABLE IF NOT EXISTS delivery_orders (
    id TEXT PRIMARY KEY NOT NULL,
    order_id TEXT NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    batch_no INTEGER NOT NULL DEFAULT 1,
    do_no TEXT NOT NULL,
    delivery_date TEXT NOT NULL,
    delivered_at TEXT,
    receiver_name TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_delivery_orders_order_id ON delivery_orders(order_id);

CREATE TABLE IF NOT EXISTS delivery_order_items (
    id TEXT PRIMARY KEY NOT NULL,
    delivery_order_id TEXT NOT NULL REFERENCES delivery_orders(id) ON DELETE CASCADE,
    order_item_id TEXT NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    unit_snapshot TEXT NOT NULL DEFAULT 'PCS',
    qty_delivered REAL NOT NULL CHECK (qty_delivered > 0),
    item_note TEXT NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS idx_delivery_order_items_do_id ON delivery_order_items(delivery_order_id);
CREATE INDEX IF NOT EXISTS idx_delivery_order_items_oi_id ON delivery_order_items(order_item_id);
