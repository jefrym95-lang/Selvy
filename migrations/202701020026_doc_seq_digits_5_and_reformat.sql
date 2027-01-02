-- Configurable sequence digit count (default 5 digits, e.g. SDJ-2026-00001)
-- and safe conversion of existing 6-digit compact numbers (*-YYYY-0XXXXX -> *-YYYY-XXXXX)
ALTER TABLE company_settings ADD COLUMN doc_seq_digits INTEGER NOT NULL DEFAULT 5;

-- 1. Orders: quotation_no
UPDATE orders
SET quotation_no = substr(quotation_no, 1, length(quotation_no) - 6) || substr(quotation_no, length(quotation_no) - 4)
WHERE quotation_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]'
  AND NOT EXISTS (
      SELECT 1 FROM orders o2
      WHERE o2.quotation_no = substr(orders.quotation_no, 1, length(orders.quotation_no) - 6) || substr(orders.quotation_no, length(orders.quotation_no) - 4)
  );

-- 2. Orders: invoice_no
UPDATE orders
SET invoice_no = substr(invoice_no, 1, length(invoice_no) - 6) || substr(invoice_no, length(invoice_no) - 4)
WHERE invoice_no IS NOT NULL
  AND invoice_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]'
  AND NOT EXISTS (
      SELECT 1 FROM orders o2
      WHERE o2.invoice_no = substr(orders.invoice_no, 1, length(orders.invoice_no) - 6) || substr(orders.invoice_no, length(orders.invoice_no) - 4)
  );

-- 3. Orders: auto-generated po_number
UPDATE orders
SET po_number = substr(po_number, 1, length(po_number) - 6) || substr(po_number, length(po_number) - 4)
WHERE po_number GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]';

-- 4. Delivery Orders (partial batches): do_no
UPDATE delivery_orders
SET do_no = substr(do_no, 1, length(do_no) - 6) || substr(do_no, length(do_no) - 4)
WHERE do_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]'
  AND NOT EXISTS (
      SELECT 1 FROM delivery_orders d2
      WHERE d2.do_no = substr(delivery_orders.do_no, 1, length(delivery_orders.do_no) - 6) || substr(delivery_orders.do_no, length(delivery_orders.do_no) - 4)
  );

-- 5a. Orders: rebuild aggregated do_no for orders that have delivery_orders batches
UPDATE orders
SET do_no = (
    SELECT GROUP_CONCAT(do_no, ', ')
    FROM (
        SELECT d.do_no
        FROM delivery_orders d
        WHERE d.order_id = orders.id
        ORDER BY d.batch_no ASC, d.created_at ASC
    )
)
WHERE EXISTS (SELECT 1 FROM delivery_orders d WHERE d.order_id = orders.id);

-- 5b. Orders: main (non-partial) do_no
UPDATE orders
SET do_no = substr(do_no, 1, length(do_no) - 6) || substr(do_no, length(do_no) - 4)
WHERE do_no IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM delivery_orders d WHERE d.order_id = orders.id)
  AND do_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]';

-- 6. Purchases: purchase_no
UPDATE purchases
SET purchase_no = substr(purchase_no, 1, length(purchase_no) - 6) || substr(purchase_no, length(purchase_no) - 4)
WHERE purchase_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]'
  AND NOT EXISTS (
      SELECT 1 FROM purchases p2
      WHERE p2.purchase_no = substr(purchases.purchase_no, 1, length(purchases.purchase_no) - 6) || substr(purchases.purchase_no, length(purchases.purchase_no) - 4)
  );

-- 7. Expenses: expense_no
UPDATE expenses
SET expense_no = substr(expense_no, 1, length(expense_no) - 6) || substr(expense_no, length(expense_no) - 4)
WHERE expense_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]'
  AND NOT EXISTS (
      SELECT 1 FROM expenses e2
      WHERE e2.expense_no = substr(expenses.expense_no, 1, length(expenses.expense_no) - 6) || substr(expenses.expense_no, length(expenses.expense_no) - 4)
  );

-- 8. Supplier Inquiries (RFQ): rfq_no
UPDATE supplier_inquiries
SET rfq_no = substr(rfq_no, 1, length(rfq_no) - 6) || substr(rfq_no, length(rfq_no) - 4)
WHERE rfq_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]'
  AND NOT EXISTS (
      SELECT 1 FROM supplier_inquiries s2
      WHERE s2.rfq_no = substr(supplier_inquiries.rfq_no, 1, length(supplier_inquiries.rfq_no) - 6) || substr(supplier_inquiries.rfq_no, length(supplier_inquiries.rfq_no) - 4)
  );

-- 9. Stock Adjustments: adjustment_no
UPDATE stock_adjustments
SET adjustment_no = substr(adjustment_no, 1, length(adjustment_no) - 6) || substr(adjustment_no, length(adjustment_no) - 4)
WHERE adjustment_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]'
  AND NOT EXISTS (
      SELECT 1 FROM stock_adjustments a2
      WHERE a2.adjustment_no = substr(stock_adjustments.adjustment_no, 1, length(stock_adjustments.adjustment_no) - 6) || substr(stock_adjustments.adjustment_no, length(stock_adjustments.adjustment_no) - 4)
  );

-- 10. Stock Ledger voucher numbers
UPDATE stock_ledger_entries
SET voucher_no = substr(voucher_no, 1, length(voucher_no) - 6) || substr(voucher_no, length(voucher_no) - 4)
WHERE voucher_no GLOB '*-20[0-9][0-9]-0[0-9][0-9][0-9][0-9][0-9]';
