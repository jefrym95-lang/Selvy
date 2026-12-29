-- Normalize all existing product names and transaction item snapshots to ALL CAPS
UPDATE products
SET name = UPPER(TRIM(name)),
    updated_at = datetime('now')
WHERE name != UPPER(TRIM(name));

UPDATE order_items
SET product_name_snapshot = UPPER(TRIM(product_name_snapshot))
WHERE product_name_snapshot != UPPER(TRIM(product_name_snapshot));

UPDATE purchase_items
SET product_name_snapshot = UPPER(TRIM(product_name_snapshot))
WHERE product_name_snapshot != UPPER(TRIM(product_name_snapshot));

UPDATE delivery_order_items
SET product_name_snapshot = UPPER(TRIM(product_name_snapshot))
WHERE product_name_snapshot != UPPER(TRIM(product_name_snapshot));
