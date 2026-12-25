use selvy_domain::{
    CreateOrderInput, CreateOrderItemInput, OrderStatus, PaymentStatus, PaymentType,
    RecordPaymentInput,
};
use selvy_infra::{
    CustomerRepo, DashboardRepo, OrderFilter, OrderRepo, ProductRepo, SettingsRepo,
    build_backup_snapshot, create_pool, export_orders_xlsx, generate_delivery_order_pdf,
    generate_invoice_pdf, generate_quotation_pdf,
};

#[tokio::test]
async fn test_full_kkm_order_lifecycle_ppn_dp_pdf_xlsx_and_backup_snapshot() {
    let pool = create_pool("sqlite::memory:").await.expect("create pool");

    // 1. Verify default settings have PPN = 0% and DP = 0%
    let settings = SettingsRepo::get_company(&pool).await.unwrap();
    assert_eq!(settings.default_tax_rate_bps, 0);
    assert_eq!(settings.default_dp_percent_bps, 0);
    assert_eq!(settings.company_name, "CV. KRISNA KARYA MANDIRI");

    // 2. Create Customer & Product
    let cust = CustomerRepo::upsert(
        &pool,
        None,
        Some("ID003"),
        "CV. Sukses Marine Supply",
        "Jl. Dewi Sartika No. 02",
        "Samarinda Kota",
        "Samarinda",
        "0823-3105-5118",
        "Bapak Excel Saputra",
        "082331055118",
        None,
        "",
    )
    .await
    .unwrap();

    let prod = ProductRepo::upsert(
        &pool,
        None,
        Some("PRD-0001"),
        "Oli Meditran S SAE 40",
        "drum", // should normalize to DRUM
        6_200_000,
        5_890_000,
    )
    .await
    .unwrap();
    assert_eq!(prod.unit_code, "DRUM");

    // 3. Create Order with default PPN 0%, DP 0%
    let detail = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-01-17".to_string(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "Test order".to_string(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: prod.unit_code.clone(),
                qty: 5.0,
                unit_price: prod.sell_price,
                unit_cost: prod.buy_price,
                item_note: String::new(),
            }],
        },
        None,
        "Test Runner",
    )
    .await
    .unwrap();

    assert_eq!(detail.order.quotation_no, "KKM-001/ID003/2026/001/17");
    assert_eq!(detail.order.subtotal_amount, 31_000_000);
    assert_eq!(detail.order.tax_amount, 0);
    assert_eq!(detail.order.grand_total, 31_000_000);
    assert_eq!(detail.order.dp_amount, 0);
    assert_eq!(detail.order.total_cogs, 29_450_000);
    assert_eq!(detail.order.total_profit, 1_550_000);

    // 4. Enable PPN 11% & DP 30% on this order
    let detail = OrderRepo::update_financial_terms(
        &pool,
        &detail.order.id,
        1100,
        3000,
        None,
        None,
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(detail.order.tax_amount, 3_410_000);
    assert_eq!(detail.order.grand_total, 34_410_000);
    assert_eq!(detail.order.dp_amount, 10_323_000);

    // 5. Mark Quotation Sent -> Receive PO
    let detail =
        OrderRepo::mark_quotation_sent(&pool, &detail.order.id, "2026-01-18", None, "Test Runner")
            .await
            .unwrap();
    assert_eq!(detail.order.status, OrderStatus::QuotationSent);

    let detail = OrderRepo::record_po_received(
        &pool,
        &detail.order.id,
        "005/PO/SJB-KKM/I/2026",
        "2026-01-19",
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(detail.order.status, OrderStatus::PoReceived);
    assert_eq!(
        detail.order.invoice_no.as_deref(),
        Some("INV-001/ID003/2026/001/17")
    );
    assert_eq!(
        detail.order.do_no.as_deref(),
        Some("DO-001/ID003/2026/001/17")
    );

    // 6. Delivery Update
    let detail = OrderRepo::update_delivery(
        &pool,
        &detail.order.id,
        Some("2026-01-19"),
        Some("2026-01-20"),
        "Bapak Excel",
        "Diterima lengkap",
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(detail.order.status, OrderStatus::Delivered);

    // 7. Record DP payment -> PARTIAL, then Pelunasan -> PAID
    let detail = OrderRepo::record_payment(
        &pool,
        RecordPaymentInput {
            order_id: detail.order.id.clone(),
            payment_date: "2026-01-19".to_string(),
            amount: 10_323_000,
            payment_type: PaymentType::Dp,
            method: "TRANSFER".to_string(),
            bank_account_id: Some("bank-bca-1".to_string()),
            reference_no: "TRF-001".to_string(),
            notes: "DP 30%".to_string(),
        },
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(detail.order.payment_status, PaymentStatus::Partial);
    assert_eq!(detail.order.remaining_amount, 24_087_000);

    let detail = OrderRepo::record_payment(
        &pool,
        RecordPaymentInput {
            order_id: detail.order.id.clone(),
            payment_date: "2026-01-25".to_string(),
            amount: 24_087_000,
            payment_type: PaymentType::Pelunasan,
            method: "TRANSFER".to_string(),
            bank_account_id: Some("bank-bca-1".to_string()),
            reference_no: "TRF-002".to_string(),
            notes: "Pelunasan".to_string(),
        },
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(detail.order.payment_status, PaymentStatus::Paid);
    assert_eq!(detail.order.status, OrderStatus::Paid);
    assert_eq!(detail.order.remaining_amount, 0);

    // 8. Verify PDF Generation (Quotation, Delivery Order, Invoice)
    let banks = SettingsRepo::list_bank_accounts(&pool).await.unwrap();
    let pdf_q = generate_quotation_pdf(&detail, &settings).unwrap();
    let pdf_d = generate_delivery_order_pdf(&detail, &settings).unwrap();
    let pdf_i = generate_invoice_pdf(&detail, &settings, &banks).unwrap();
    assert!(pdf_q.starts_with(b"%PDF-"));
    assert!(pdf_d.starts_with(b"%PDF-"));
    assert!(pdf_i.starts_with(b"%PDF-"));

    // 9. Verify Excel Export
    let orders = OrderRepo::list_orders(&pool, &OrderFilter::default())
        .await
        .unwrap();
    let xlsx = export_orders_xlsx("Test", &orders).unwrap();
    assert!(xlsx.starts_with(b"PK"));

    // 10. Verify Dashboard Analytics & Backup Snapshot (6 tabs)
    let ov = DashboardRepo::get_overview(&pool, 2026, 1).await.unwrap();
    assert_eq!(ov.annual_tx_count, 1);
    assert_eq!(ov.annual_revenue, 34_410_000);
    assert_eq!(ov.annual_cogs, 29_450_000);
    assert_eq!(ov.annual_profit, 1_550_000);
    assert_eq!(ov.total_unpaid_ar, 0);

    let snap = build_backup_snapshot(&pool).await.unwrap();
    assert_eq!(snap.tabs.len(), 6);
    assert_eq!(snap.orders_count, 1);
    assert_eq!(snap.customers_count, 1);
    assert_eq!(snap.products_count, 1);
}
