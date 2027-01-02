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
    assert_eq!(settings.company_name, "PT. SILEM DELAPAN JAYA");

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

    assert_eq!(detail.order.quotation_no, "SDJ-2026-000001");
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
    assert_eq!(detail.order.invoice_no.as_deref(), Some("INV-2026-000001"));
    assert_eq!(detail.order.do_no.as_deref(), Some("DO-2026-000001"));

    // 6. Delivery Update
    let detail = OrderRepo::update_delivery(
        &pool,
        &detail.order.id,
        None,
        Some("2026-01-19"),
        Some("2026-01-20"),
        "Pak Supir Hendra",
        "Bapak Excel",
        "Diterima lengkap",
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(detail.order.status, OrderStatus::Delivered);
    assert_eq!(detail.order.sender_name, "Pak Supir Hendra");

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
            idempotency_key: Some("idem-dp-001".to_string()),
        },
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(detail.order.payment_status, PaymentStatus::Partial);
    assert_eq!(detail.order.remaining_amount, 24_087_000);

    // Retry with same idempotency_key must NOT double-insert payment
    let retry_detail = OrderRepo::record_payment(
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
            idempotency_key: Some("idem-dp-001".to_string()),
        },
        None,
        "Test Runner",
    )
    .await
    .unwrap();
    assert_eq!(retry_detail.order.paid_amount, 10_323_000);
    assert_eq!(retry_detail.payments.len(), 1);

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
            idempotency_key: None,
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
    let pdf_q = generate_quotation_pdf(&detail, &settings, &banks).unwrap();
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

#[tokio::test]
async fn test_customer_pricing_defaults_to_highest_and_theme_palette() {
    let pool = create_pool("sqlite::memory:").await.expect("create pool");

    // Verify default global theme palette & update persistence
    let s0 = SettingsRepo::get_company(&pool).await.unwrap();
    assert_eq!(s0.theme_palette, "cobalt-navy");
    let s1 = SettingsRepo::update_theme_palette(&pool, "emerald-exec", "#047857")
        .await
        .unwrap();
    assert_eq!(s1.theme_palette, "emerald-exec");
    assert_eq!(s1.theme_custom_primary, "#047857");

    // Create 2 customers + 1 product (base sell_price = 5_000_000)
    let cust_a = CustomerRepo::upsert(
        &pool,
        None,
        Some("ID101"),
        "PT Customer A",
        "",
        "",
        "Samarinda",
        "",
        "",
        "",
        None,
        "",
    )
    .await
    .unwrap();
    let cust_b = CustomerRepo::upsert(
        &pool,
        None,
        Some("ID102"),
        "PT Customer B",
        "",
        "",
        "Samarinda",
        "",
        "",
        "",
        None,
        "",
    )
    .await
    .unwrap();
    let prod = ProductRepo::upsert(
        &pool,
        None,
        Some("PRD-PRICE-1"),
        "Oli Industri X",
        "DRUM",
        5_000_000,
        4_200_000,
    )
    .await
    .unwrap();

    // Give Customer A a higher special price (6_200_000)
    selvy_infra::CustomerPriceRepo::upsert(&pool, &cust_a.id, &prod.id, 6_200_000, "Kontrak A")
        .await
        .unwrap();

    // Customer B has NO custom price -> must default to the HIGHEST price (6_200_000)!
    let cat_b =
        selvy_infra::CustomerPriceRepo::effective_catalog_for_customer(&pool, Some(&cust_b.id))
            .await
            .unwrap();
    assert_eq!(cat_b.len(), 1);
    assert_eq!(cat_b[0].default_highest_price, 6_200_000);
    assert_eq!(cat_b[0].effective_price, 6_200_000);
    assert!(!cat_b[0].is_custom_price);

    // Now set Customer B's custom negotiated price (5_400_000)
    selvy_infra::CustomerPriceRepo::upsert(&pool, &cust_b.id, &prod.id, 5_400_000, "Diskon B")
        .await
        .unwrap();
    let cat_b2 =
        selvy_infra::CustomerPriceRepo::effective_catalog_for_customer(&pool, Some(&cust_b.id))
            .await
            .unwrap();
    assert_eq!(cat_b2[0].effective_price, 5_400_000);
    assert!(cat_b2[0].is_custom_price);
    assert_eq!(cat_b2[0].default_highest_price, 6_200_000);
}

#[tokio::test]
async fn test_expanded_settings_and_granular_rbac_roles() {
    let pool = create_pool("sqlite::memory:").await.expect("create pool");

    // 1. Verify 7 built-in roles exist (including STAFF_ADMIN)
    let roles = selvy_infra::RoleRepo::list_roles(&pool).await.unwrap();
    assert_eq!(roles.len(), 7);
    assert!(roles.iter().any(|r| r.code == "OWNER" && r.is_system));
    assert!(roles.iter().any(|r| r.code == "MANAGER" && r.is_system));
    assert!(roles.iter().any(|r| r.code == "STAFF_ADMIN" && r.is_system));
    assert!(roles.iter().any(|r| r.code == "SALES" && r.is_system));
    assert!(roles.iter().any(|r| r.code == "FINANCE" && r.is_system));
    assert!(roles.iter().any(|r| r.code == "WAREHOUSE" && r.is_system));
    assert!(roles.iter().any(|r| r.code == "VIEWER" && r.is_system));

    // 2. Create custom role KASIR_CABANG with specific permissions
    let kasir_role = selvy_infra::RoleRepo::upsert_role(
        &pool,
        "kasir cabang",
        "Kasir Cabang",
        "Catat pembayaran & lihat order tanpa ubah pengaturan",
        &[
            "dashboard.view".to_string(),
            "orders.view".to_string(),
            "payments.record".to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(kasir_role.code, "KASIR_CABANG");
    assert!(!kasir_role.is_system);
    assert_eq!(kasir_role.permissions.len(), 3);

    // 3. Assign new user to KASIR_CABANG & authenticate
    let u = selvy_infra::AuthRepo::create_user_with_role_code(
        &pool,
        "kasir1",
        "Rina Kasir",
        "rina@example.com",
        "rahasia123",
        "KASIR_CABANG",
    )
    .await
    .unwrap();
    assert_eq!(u.role_code, "KASIR_CABANG");
    assert!(u.can_record_payment());
    assert!(!u.can_manage_settings());
    assert!(!u.can_manage_orders());
    assert!(!u.can_view_cost_and_profit());

    let authed = selvy_infra::AuthRepo::authenticate(&pool, "kasir1", "rahasia123")
        .await
        .unwrap()
        .expect("should authenticate");
    assert_eq!(authed.role_code, "KASIR_CABANG");
    assert!(authed.can_record_payment());
    assert!(!authed.can_manage_users());

    // 4. Expanded company settings persistence
    let mut s = SettingsRepo::get_company(&pool).await.unwrap();
    s.tax_id = "01.234.567.8-722.000".to_string();
    s.payment_terms_days = 30;
    s.ui_density = "compact".to_string();
    s.print_show_letterhead = false;
    s.quotation_notes = "Harga loco Samarinda.".to_string();
    let updated = SettingsRepo::update_company(&pool, &s).await.unwrap();
    assert_eq!(updated.tax_id, "01.234.567.8-722.000");
    assert_eq!(updated.payment_terms_days, 30);
    assert_eq!(updated.ui_density, "compact");
    assert!(!updated.print_show_letterhead);
    assert_eq!(updated.quotation_notes, "Harga loco Samarinda.");
}

#[tokio::test]
async fn test_phase0_cancel_guard_password_change_and_verified_backup() {
    let pool = create_pool("sqlite::memory:").await.unwrap();

    // 1. Password change revokes other sessions
    let user = selvy_infra::AuthRepo::create_user_with_role_code(
        &pool,
        "budi",
        "Budi Finance",
        "budi@example.com",
        "passwordAwal1",
        "FINANCE",
    )
    .await
    .unwrap();
    let s1 = selvy_infra::AuthRepo::create_session(&pool, &user.id, 24)
        .await
        .unwrap();
    let s2 = selvy_infra::AuthRepo::create_session(&pool, &user.id, 24)
        .await
        .unwrap();
    selvy_infra::AuthRepo::change_password(
        &pool,
        &user.id,
        "passwordAwal1",
        "passwordBaru2",
        Some(&s1),
    )
    .await
    .unwrap();
    assert!(
        selvy_infra::AuthRepo::get_user_by_session(&pool, &s1)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        selvy_infra::AuthRepo::get_user_by_session(&pool, &s2)
            .await
            .unwrap()
            .is_none()
    );

    // 2. Cancel order blocked when payment exists
    let cust = CustomerRepo::upsert(
        &pool,
        None,
        Some("ID901"),
        "PT Uji Batal",
        "Jl. Uji",
        "Samarinda Kota",
        "Samarinda",
        "08123",
        "PIC",
        "08123",
        None,
        "",
    )
    .await
    .unwrap();
    let prod = ProductRepo::upsert(
        &pool,
        None,
        Some("PRD-901"),
        "Barang Uji",
        "PCS",
        100_000,
        80_000,
    )
    .await
    .unwrap();
    let order = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id,
            order_date: "2026-02-01".to_string(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: String::new(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id),
                product_name: prod.name,
                unit_code: "PCS".to_string(),
                qty: 2.0,
                unit_price: 100_000,
                unit_cost: 80_000,
                item_note: String::new(),
            }],
        },
        None,
        "Test",
    )
    .await
    .unwrap();
    OrderRepo::record_payment(
        &pool,
        RecordPaymentInput {
            order_id: order.order.id.clone(),
            payment_date: "2026-02-01".to_string(),
            amount: 50_000,
            payment_type: PaymentType::Dp,
            method: "TRANSFER".to_string(),
            bank_account_id: None,
            reference_no: "DP".to_string(),
            notes: String::new(),
            idempotency_key: None,
        },
        None,
        "Test",
    )
    .await
    .unwrap();
    let cancel_err =
        OrderRepo::cancel_order(&pool, &order.order.id, "Coba batal", None, "Test").await;
    assert!(
        cancel_err.is_err(),
        "Cancelling an order with recorded payment must fail"
    );

    // 3. Verified backup creates and integrity-checks a file-backed SQLite DB
    let tmp_dir = std::env::temp_dir().join(format!("selvy-backup-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let src_db = tmp_dir.join("source.db");
    let file_pool = create_pool(&format!("sqlite://{}", src_db.display()))
        .await
        .unwrap();
    let backup_dir = tmp_dir.join("backups");
    let backup_path = selvy_infra::run_verified_backup(&file_pool, backup_dir.to_str().unwrap(), 2)
        .await
        .unwrap();
    assert!(std::path::Path::new(&backup_path).exists());
    file_pool.close().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn test_auto_add_new_item_to_master_and_deduplicate_products() {
    let pool = create_pool("sqlite::memory:").await.expect("create pool");

    let cust = CustomerRepo::upsert(
        &pool,
        None,
        Some("ID900"),
        "PT. Uji Otomatis Stok",
        "Jl. Merdeka 10",
        "Samarinda",
        "Samarinda",
        "0812-0000-9999",
        "PIC Uji",
        "081200009999",
        None,
        "",
    )
    .await
    .unwrap();

    // 1. Create an order with a brand-new item NOT in Master Barang, plus a duplicate line
    //    for that same item with different casing/trailing dot.
    let order1 = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-28".to_string(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "Test auto add item".to_string(),
            items: vec![
                CreateOrderItemInput {
                    product_id: None,
                    product_name: "Seal Kit Excavator PC200 Baru".to_string(),
                    unit_code: "SET".to_string(),
                    qty: 2.0,
                    unit_price: 850_000,
                    unit_cost: 0,
                    item_note: String::new(),
                },
                CreateOrderItemInput {
                    product_id: None,
                    product_name: "seal kit excavator pc200 baru.".to_string(),
                    unit_code: "SET".to_string(),
                    qty: 3.0,
                    unit_price: 850_000,
                    unit_cost: 0,
                    item_note: String::new(),
                },
            ],
        },
        None,
        "Admin",
    )
    .await
    .unwrap();

    // Duplicate lines within the same quotation must merge into 1 line with qty = 5.0
    assert_eq!(order1.items.len(), 1);
    assert!((order1.items[0].qty - 5.0).abs() < 1e-6);
    assert_eq!(order1.items[0].line_total, 4_250_000);
    let auto_prod_id = order1.items[0]
        .product_id
        .clone()
        .expect("New item must be automatically created and linked to Master Barang");

    // Verify it now exists in Master Barang with sell_price = 850_000
    let prods = ProductRepo::list(&pool, None, 100).await.unwrap();
    assert_eq!(prods.len(), 1);
    assert_eq!(prods[0].id, auto_prod_id);
    assert_eq!(prods[0].name, "SEAL KIT EXCAVATOR PC200 BARU");
    assert_eq!(prods[0].sell_price, 850_000);

    // 2. Creating a second order with a spacing/casing variant must reuse the exact same product_id
    let order2 = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-28".to_string(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "Test reuse item".to_string(),
            items: vec![CreateOrderItemInput {
                product_id: None,
                product_name: "  SEAL  KIT   EXCAVATOR PC200 BARU. ".to_string(),
                unit_code: "SET".to_string(),
                qty: 1.0,
                unit_price: 900_000,
                unit_cost: 0,
                item_note: String::new(),
            }],
        },
        None,
        "Admin",
    )
    .await
    .unwrap();

    assert_eq!(
        order2.items[0].product_id.as_deref(),
        Some(auto_prod_id.as_str())
    );
    let prods_after = ProductRepo::list(&pool, None, 100).await.unwrap();
    assert_eq!(prods_after.len(), 1, "Must not create duplicate product");

    // 3. Simulate pre-existing duplicate products in DB and verify deduplicate_existing_products
    //    merges them into 1, keeps the highest sell_price, and merges their transactions.
    let dup_a = ProductRepo::upsert(
        &pool,
        None,
        Some("DUP-A"),
        "Oli 15W-40 Engine",
        "DRUM",
        6_500_000,
        0,
    )
    .await
    .unwrap();
    let dup_b = ProductRepo::upsert(
        &pool,
        None,
        Some("DUP-B"),
        "  oli   15W-40 engine. ",
        "DRUM",
        7_200_000,
        0,
    )
    .await
    .unwrap();
    assert_ne!(dup_a.id, dup_b.id);

    // Attach an order item referencing the duplicate directly
    let order3 = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-28".to_string(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "Test dedup".to_string(),
            items: vec![CreateOrderItemInput {
                product_id: Some(dup_b.id.clone()),
                product_name: dup_b.name.clone(),
                unit_code: "DRUM".to_string(),
                qty: 2.0,
                unit_price: 7_200_000,
                unit_cost: 0,
                item_note: String::new(),
            }],
        },
        None,
        "Admin",
    )
    .await
    .unwrap();

    let merged = selvy_infra::deduplicate_existing_products(&pool)
        .await
        .unwrap();
    assert_eq!(merged, 1, "Expected 1 duplicate product to be merged");

    let active_after = ProductRepo::list(&pool, Some("15W-40"), 50).await.unwrap();
    assert_eq!(active_after.len(), 1);
    assert_eq!(active_after[0].sell_price, 7_200_000);
    assert_eq!(active_after[0].name, "OLI 15W-40 ENGINE");

    let refreshed_order3 = OrderRepo::get_detail(&pool, &order3.order.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refreshed_order3.items[0].product_id.as_deref(),
        Some(active_after[0].id.as_str())
    );
}

#[tokio::test]
async fn test_customer_product_crud_and_purchase_lifecycle() {
    let pool = create_pool("sqlite::memory:").await.expect("create pool");

    // 1. Customer CRUD: Create -> Edit -> Deactivate
    let c = CustomerRepo::upsert(
        &pool,
        None,
        None,
        "PT. Sumber Makmur",
        "Jl. Mawar 1",
        "",
        "Samarinda",
        "0811111111",
        "Pak Budi",
        "0811111111",
        None,
        "",
    )
    .await
    .unwrap();
    let c_edited = CustomerRepo::upsert(
        &pool,
        Some(&c.id),
        Some(&c.code),
        "PT. Sumber Makmur Jaya",
        "Jl. Mawar 99",
        "",
        "Balikpapan",
        "0811222222",
        "Ibu Sari",
        "0811222222",
        None,
        "",
    )
    .await
    .unwrap();
    assert_eq!(c_edited.name, "PT. Sumber Makmur Jaya");
    assert_eq!(c_edited.city, "Balikpapan");

    CustomerRepo::deactivate(&pool, &c.id).await.unwrap();
    let active_custs = CustomerRepo::list(&pool, None).await.unwrap();
    assert!(active_custs.is_empty());

    // 2. Supplier & Purchase lifecycle
    let sup = selvy_infra::SupplierRepo::upsert(
        &pool,
        None,
        None,
        "PT. Distributor Oli Nusantara",
        "081299998888",
        "Surabaya",
        "Jl. Industri 5",
        "Pak Hendra",
        "Tempo 30 hari",
    )
    .await
    .unwrap();
    assert_eq!(sup.code, "SUP-001");

    let pur = selvy_infra::PurchaseRepo::create_purchase(
        &pool,
        selvy_domain::CreatePurchaseInput {
            supplier_id: Some(sup.id.clone()),
            supplier_name: sup.name.clone(),
            supplier_invoice_no: "INV-SUP-001".to_string(),
            purchase_date: "2026-12-28".to_string(),
            tax_rate_bps: 0,
            mark_received: false,
            notes: "Restock gudang".to_string(),
            items: vec![selvy_domain::CreatePurchaseItemInput {
                product_id: None,
                product_name: "Grease Heavy Duty EP2".to_string(),
                unit_code: "PAIL".to_string(),
                qty: 10.0,
                unit_cost: 650_000,
                item_note: String::new(),
            }],
        },
        "Admin",
    )
    .await
    .unwrap();
    assert_eq!(pur.purchase.grand_total, 6_500_000);
    assert_eq!(pur.purchase.status, "ORDERED");
    assert_eq!(pur.purchase.payment_status, "UNPAID");

    // New item must be auto-added to Master Barang
    let prods = ProductRepo::list(&pool, Some("Grease Heavy Duty"), 10)
        .await
        .unwrap();
    assert_eq!(prods.len(), 1);

    // Mark received + record partial payment
    selvy_infra::PurchaseRepo::mark_received(&pool, &pur.purchase.id)
        .await
        .unwrap();
    selvy_infra::PurchaseRepo::record_payment(
        &pool,
        &pur.purchase.id,
        selvy_domain::RecordPurchasePaymentInput {
            payment_date: "2026-12-28".to_string(),
            amount: 4_000_000,
            method: "TRANSFER".to_string(),
            reference_no: "TRF-001".to_string(),
            notes: "DP pembelian".to_string(),
        },
        "Admin",
    )
    .await
    .unwrap();

    let updated = selvy_infra::PurchaseRepo::get_detail(&pool, &pur.purchase.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.purchase.status, "RECEIVED");
    assert_eq!(updated.purchase.payment_status, "PARTIAL");
    assert_eq!(updated.purchase.remaining_amount, 2_500_000);

    // Product deactivate works cleanly
    ProductRepo::deactivate(&pool, &prods[0].id).await.unwrap();
    let prods_after = ProductRepo::list(&pool, Some("Grease Heavy Duty"), 10)
        .await
        .unwrap();
    assert!(prods_after.is_empty());
}

#[tokio::test]
async fn test_hidden_superuser_is_invisible_and_authenticates() {
    let pool = create_pool("sqlite::memory:").await.unwrap();

    // Seed hidden superuser first, then ensure_default_owner still creates admin
    let created_su = selvy_infra::AuthRepo::ensure_hidden_superuser(
        &pool,
        "jefry.m95@gmail.com",
        "SuperSecret99!",
        "Jefri (Support)",
    )
    .await
    .unwrap();
    assert!(created_su);

    let created_admin =
        selvy_infra::AuthRepo::ensure_default_owner(&pool, "admin", "AdminPass99!", "Admin")
            .await
            .unwrap();
    assert!(created_admin);

    // Hidden superuser can log in via email and has OWNER privileges
    let su = selvy_infra::AuthRepo::authenticate(&pool, "jefry.m95@gmail.com", "SuperSecret99!")
        .await
        .unwrap()
        .expect("Hidden superuser must authenticate");
    assert_eq!(su.role_code, "OWNER");
    assert!(su.has_perm("users.manage"));
    assert!(su.has_perm("settings.manage"));

    // Hidden superuser is NOT listed in Manajemen User
    let visible = selvy_infra::AuthRepo::list_users(&pool).await.unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].username, "admin");
    assert!(!visible.iter().any(|u| u.email == "jefry.m95@gmail.com"));
}

#[tokio::test]
async fn test_staff_admin_role_anti_fraud_permissions() {
    let pool = create_pool("sqlite::memory:").await.unwrap();

    let created = selvy_infra::AuthRepo::ensure_default_staff_admin(
        &pool,
        "staff_admin",
        "StaffPass99!",
        "Staff Admin Operasional",
    )
    .await
    .unwrap();
    assert!(created);

    let staff = selvy_infra::AuthRepo::authenticate(&pool, "staff_admin", "StaffPass99!")
        .await
        .unwrap()
        .expect("staff_admin must authenticate");

    // Operational permissions allowed (complete Pembelian -> Penjualan without sensitive profit/admin)
    assert_eq!(staff.role_code, "STAFF_ADMIN");
    assert!(staff.can_manage_orders());
    assert!(staff.can_approve_po());
    assert!(staff.can_manage_delivery());
    assert!(staff.can_record_payment());
    assert!(staff.can_manage_customers());
    assert!(staff.can_manage_pricing());
    assert!(staff.can_manage_products());
    assert!(staff.can_view_reports());
    assert!(staff.can_export_reports());

    // Anti-fraud & sensitive permissions strictly denied
    assert!(!staff.can_view_cost_and_profit());
    assert!(!staff.can_view_smart_ai());
    assert!(!staff.can_approve_quotation());
    assert!(!staff.can_manage_settings());
    assert!(!staff.can_manage_users());
}

#[tokio::test]
async fn test_user_edit_item_revision_and_partial_deliveries() {
    let pool = create_pool("sqlite::memory:").await.unwrap();

    // 1. Edit user profile & reset password
    let u = selvy_infra::AuthRepo::create_user_with_role_code(
        &pool,
        "staf_lama",
        "Staf Lama",
        "lama@test.id",
        "PasswordAwal1!",
        "STAFF_ADMIN",
    )
    .await
    .unwrap();
    selvy_infra::AuthRepo::update_user_profile(
        &pool,
        &u.id,
        "staf_baru",
        "Staf Baru",
        "baru@test.id",
        "SALES",
        Some("PasswordBaru99!"),
    )
    .await
    .unwrap();
    let authed = selvy_infra::AuthRepo::authenticate(&pool, "staf_baru", "PasswordBaru99!")
        .await
        .unwrap()
        .expect("Edited user must log in with new username and password");
    assert_eq!(authed.full_name, "Staf Baru");
    assert_eq!(authed.role_code, "SALES");

    // 2. Create order, revise items, verify approval reset & total recalculation
    let cust = CustomerRepo::upsert(
        &pool,
        None,
        Some("ID888"),
        "PT Parsial Jaya",
        "Jl. Tes",
        "",
        "Samarinda",
        "08123",
        "PIC",
        "08123",
        None,
        "",
    )
    .await
    .unwrap();
    let prod = ProductRepo::upsert(
        &pool,
        None,
        Some("BRG-P1"),
        "Oli Hidrolik",
        "DRUM",
        2_000_000,
        1_500_000,
    )
    .await
    .unwrap();

    let created = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-28".into(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "".into(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: "DRUM".into(),
                qty: 5.0,
                unit_price: 2_000_000,
                unit_cost: 1_500_000,
                item_note: "".into(),
            }],
        },
        None,
        "Admin",
    )
    .await
    .unwrap();
    assert_eq!(created.order.grand_total, 10_000_000);

    // Revise qty from 5 -> 10 drums & price -> 2.100.000
    let revised = OrderRepo::replace_order_items(
        &pool,
        &created.order.id,
        vec![CreateOrderItemInput {
            product_id: Some(prod.id.clone()),
            product_name: prod.name.clone(),
            unit_code: "DRUM".into(),
            qty: 10.0,
            unit_price: 2_100_000,
            unit_cost: 0, // auto-filled from Master Barang / prior snapshot!
            item_note: "".into(),
        }],
        true,
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    assert_eq!(revised.order.grand_total, 21_000_000);
    assert_eq!(revised.order.total_cogs, 15_000_000);
    assert_eq!(revised.order.approval_status, "PENDING_OWNER");

    // 3. Receive PO & issue 2 partial delivery batches (4 drums + 6 drums)
    let po = OrderRepo::record_po_received(
        &pool,
        &created.order.id,
        "PO-PARSIAL-01",
        "2026-12-28",
        None,
        "Admin",
    )
    .await
    .unwrap();
    let oi_id = po.items[0].id.clone();

    let batch1 = OrderRepo::create_partial_delivery(
        &pool,
        &po.order.id,
        selvy_domain::CreatePartialDeliveryInput {
            delivery_date: "2026-12-28".into(),
            delivered_at: Some("2026-12-28".into()),
            sender_name: "Supir Agung".into(),
            receiver_name: "Budi Gudang".into(),
            notes: "Tahap 1".into(),
            items: vec![selvy_domain::CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 4.0,
                item_note: "Kirim pertama".into(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    assert_eq!(batch1.delivery.do_no, "DO-2026-000001");
    assert_eq!(batch1.delivery.sender_name, "Supir Agung");

    let mid = OrderRepo::get_detail(&pool, &po.order.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mid.order.status, OrderStatus::Delivering);
    assert_eq!(mid.items[0].qty_delivered, 4.0);
    assert_eq!(mid.items[0].qty_remaining(), 6.0);
    assert_eq!(mid.order.do_no.as_deref(), Some("DO-2026-000001"));

    // Over-shipment (7 > remaining 6) must fail
    let over = OrderRepo::create_partial_delivery(
        &pool,
        &po.order.id,
        selvy_domain::CreatePartialDeliveryInput {
            delivery_date: "2026-12-29".into(),
            delivered_at: None,
            sender_name: "".into(),
            receiver_name: "".into(),
            notes: "".into(),
            items: vec![selvy_domain::CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 7.0,
                item_note: "".into(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await;
    assert!(over.is_err());

    // Ship remaining 6 drums -> batch 2 gets next official sequential SJ number (DO-2612-002)
    let batch2 = OrderRepo::create_partial_delivery(
        &pool,
        &po.order.id,
        selvy_domain::CreatePartialDeliveryInput {
            delivery_date: "2026-12-29".into(),
            delivered_at: None,
            sender_name: "Supir Rizal".into(),
            receiver_name: "".into(),
            notes: "Tahap 2 pelunasan barang".into(),
            items: vec![selvy_domain::CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 6.0,
                item_note: "".into(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    assert_eq!(batch2.delivery.do_no, "DO-2026-000002");
    assert_eq!(batch2.delivery.sender_name, "Supir Rizal");

    OrderRepo::confirm_partial_delivery(
        &pool,
        &po.order.id,
        &batch2.delivery.id,
        "2026-12-29",
        "Andi Lokasi",
        None,
        "Staff Admin",
    )
    .await
    .unwrap();

    // Per-customer payment terms (NET 7 Hari) -> verify due date & overdue detection
    CustomerRepo::set_payment_terms(&pool, &cust.id, Some(7))
        .await
        .unwrap();
    let cust_reloaded = CustomerRepo::get_by_id(&pool, &cust.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cust_reloaded.payment_terms_days, Some(7));

    let final_det = OrderRepo::get_detail(&pool, &po.order.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(final_det.order.status, OrderStatus::Delivered);
    assert_eq!(final_det.order.payment_terms_days, 7);
    assert_eq!(final_det.order.terms_label(), "NET 7 Hari");
    // Invoice date is 2026-12-28 + 7 days = 2027-01-04
    assert_eq!(final_det.order.due_date_str(), "2027-01-04");
    let check_late = chrono::NaiveDate::from_ymd_opt(2027, 1, 9).unwrap();
    assert_eq!(final_det.order.days_overdue_on(check_late), 5);
    assert_eq!(final_det.deliveries.len(), 2);
    assert_eq!(
        final_det.order.do_no.as_deref(),
        Some("DO-2026-000001, DO-2026-000002")
    );
    assert!(!final_det.has_remaining_delivery());

    // Also verify configurable short purchase & expense prefixes
    let mut cfg = SettingsRepo::get_company(&pool).await.unwrap();
    cfg.purchase_prefix = "BL".into();
    cfg.expense_prefix = "OP".into();
    let cfg = SettingsRepo::update_company(&pool, &cfg).await.unwrap();
    assert_eq!(cfg.purchase_prefix, "BL");
    assert_eq!(cfg.expense_prefix, "OP");
    let d = chrono::NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
    let p_no = selvy_infra::PurchaseRepo::next_purchase_no(&pool, d)
        .await
        .unwrap();
    let e_no = selvy_infra::ExpenseRepo::next_no(&pool, d).await.unwrap();
    assert_eq!(p_no, "BL-2026-000001");
    assert_eq!(e_no, "OP-2026-000001");
}

#[tokio::test]
async fn test_web_push_vapid_and_anti_spam_deduplication() {
    let pool = create_pool("sqlite::memory:").await.unwrap();

    // 1. VAPID keypair generated once and persisted identically
    let (k1, pub1) = selvy_infra::PushRepo::ensure_vapid_keys(&pool)
        .await
        .unwrap();
    let (k2, pub2) = selvy_infra::PushRepo::ensure_vapid_keys(&pool)
        .await
        .unwrap();
    assert_eq!(k1, k2);
    assert_eq!(pub1, pub2);
    assert!(!pub1.is_empty());

    // 2. Anti-spam dedup_key: first emit returns true, repeated identical emit returns false
    let first = selvy_infra::PushRepo::emit_event(
        &pool,
        "order_created:test-123",
        "CREATE_ORDER",
        "info",
        "Penawaran Baru: SDJ-2612-001",
        "PT Test • Rp 1.000.000",
        "/orders/test-123",
        "Admin",
    )
    .await
    .unwrap();
    assert!(first);

    let duplicate = selvy_infra::PushRepo::emit_event(
        &pool,
        "order_created:test-123",
        "CREATE_ORDER",
        "info",
        "Penawaran Baru: SDJ-2612-001",
        "PT Test • Rp 1.000.000",
        "/orders/test-123",
        "Admin",
    )
    .await
    .unwrap();
    assert!(!duplicate);

    let recent = selvy_infra::PushRepo::list_recent_events(&pool, 20)
        .await
        .unwrap();
    assert_eq!(recent.len(), 1);
}

#[tokio::test]
async fn test_delete_quotation_before_and_after_po() {
    let pool = create_pool("sqlite::memory:").await.unwrap();
    let cust = CustomerRepo::upsert(
        &pool,
        None,
        None,
        "PT Pelanggan Uji",
        "Jl. Uji",
        "Kec. Uji",
        "Kota Uji",
        "08123456789",
        "Budi",
        "08123456789",
        None,
        "",
    )
    .await
    .unwrap();
    let prod = ProductRepo::upsert(
        &pool,
        None,
        None,
        "Barang Uji Hapus",
        "PCS",
        100_000,
        70_000,
    )
    .await
    .unwrap();

    let created = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-29".to_string(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "Salah input".to_string(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: prod.unit_code.clone(),
                qty: 2.0,
                unit_price: 100_000,
                unit_cost: 70_000,
                item_note: String::new(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();

    // Deleting a quotation before PO should succeed
    OrderRepo::delete_quotation(&pool, &created.order.id, None, "Staff Admin")
        .await
        .expect("should delete wrong quotation before PO");
    assert!(
        OrderRepo::get_detail(&pool, &created.order.id)
            .await
            .unwrap()
            .is_none()
    );

    // Create another quotation, advance to PO, and verify deletion is blocked
    let created2 = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id,
            order_date: "2026-12-29".to_string(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: String::new(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id),
                product_name: prod.name,
                unit_code: prod.unit_code,
                qty: 1.0,
                unit_price: 100_000,
                unit_cost: 70_000,
                item_note: String::new(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();

    OrderRepo::record_po_received(
        &pool,
        &created2.order.id,
        "PO-001",
        "2026-12-29",
        None,
        "Owner",
    )
    .await
    .unwrap();
    let blocked = OrderRepo::delete_quotation(&pool, &created2.order.id, None, "Owner").await;
    assert!(blocked.is_err(), "cannot delete order once PO is recorded");
}

#[tokio::test]
async fn test_supplier_quote_comparison_multi_store() {
    let pool = create_pool("sqlite::memory:").await.unwrap();
    let prod = ProductRepo::upsert(
        &pool,
        None,
        None,
        "Pipa Besi 2 Inch",
        "BTG",
        250_000,
        180_000,
    )
    .await
    .unwrap();

    selvy_infra::SupplierQuoteRepo::upsert(
        &pool,
        &prod.id,
        None,
        "Toko A Jaya",
        195_000,
        "Free ongkir",
        "Staff Admin",
    )
    .await
    .unwrap();
    selvy_infra::SupplierQuoteRepo::upsert(
        &pool,
        &prod.id,
        None,
        "Toko B Makmur",
        175_000,
        "Min 5 btg",
        "Staff Admin",
    )
    .await
    .unwrap();
    selvy_infra::SupplierQuoteRepo::upsert(
        &pool,
        &prod.id,
        None,
        "Toko C Sentosa",
        210_000,
        "",
        "Owner",
    )
    .await
    .unwrap();

    let comps = selvy_infra::SupplierQuoteRepo::list_comparisons(&pool, Some("Pipa"))
        .await
        .unwrap();
    assert_eq!(comps.len(), 1);
    let c = &comps[0];
    assert_eq!(c.quotes.len(), 3);
    assert_eq!(c.quotes[0].supplier_name, "Toko B Makmur");
    assert!(c.quotes[0].is_cheapest);
    assert_eq!(c.quotes[0].diff_from_cheapest, 0);
    assert_eq!(c.quotes[1].supplier_name, "Toko A Jaya");
    assert!(!c.quotes[1].is_cheapest);
    assert_eq!(c.quotes[1].diff_from_cheapest, 20_000);
    assert_eq!(c.potential_savings, 35_000);

    // Update Toko A Jaya to be cheaper than Toko B Makmur
    selvy_infra::SupplierQuoteRepo::upsert(
        &pool,
        &prod.id,
        Some(&c.quotes[1].supplier_id),
        "",
        165_000,
        "Promo",
        "Staff Admin",
    )
    .await
    .unwrap();

    let comps2 = selvy_infra::SupplierQuoteRepo::list_comparisons(&pool, None)
        .await
        .unwrap();
    assert_eq!(comps2[0].quotes[0].supplier_name, "Toko A Jaya");
    assert_eq!(comps2[0].quotes[0].unit_price, 165_000);

    // Delete one quote
    let del_id = comps2[0].quotes[2].id.clone();
    selvy_infra::SupplierQuoteRepo::delete(&pool, &del_id)
        .await
        .unwrap();
    let comps3 = selvy_infra::SupplierQuoteRepo::list_comparisons(&pool, None)
        .await
        .unwrap();
    assert_eq!(comps3[0].quotes.len(), 2);

    // Bulk-qty discount: Toko B is 175k normal, but gives 15% discount for >= 10 BTG (= 148.750)
    // while Toko A is 165k normal with no bulk discount -> at Qty 1 Toko A wins, at Qty 10 Toko B wins!
    let toko_b_id = comps3[0]
        .quotes
        .iter()
        .find(|q| q.supplier_name == "Toko B Makmur")
        .unwrap()
        .supplier_id
        .clone();
    selvy_infra::SupplierQuoteRepo::upsert_with_bulk(
        &pool,
        &prod.id,
        Some(&toko_b_id),
        "",
        175_000,
        10.0,
        1_500, // 15%
        0,
        "Diskon grosir 15%",
        "Staff Admin",
    )
    .await
    .unwrap();

    // Also add an unquoted Toko D to verify ALL suppliers appear in the matrix without typing names
    selvy_infra::SupplierRepo::upsert(
        &pool,
        None,
        None,
        "Toko D Baru",
        "",
        "Samarinda",
        "",
        "",
        "",
    )
    .await
    .unwrap();

    let matrix_qty1 =
        selvy_infra::SupplierQuoteRepo::list_matrix_for_product(&pool, &prod.id, "BTG", 1.0)
            .await
            .unwrap();
    assert!(
        matrix_qty1.len() >= 4,
        "all active suppliers must appear in matrix"
    );
    assert_eq!(matrix_qty1[0].supplier_name, "Toko A Jaya");
    assert!(matrix_qty1[0].is_cheapest);
    assert_eq!(matrix_qty1[0].effective_price, 165_000);

    let matrix_qty10 =
        selvy_infra::SupplierQuoteRepo::list_matrix_for_product(&pool, &prod.id, "BTG", 10.0)
            .await
            .unwrap();
    assert_eq!(matrix_qty10[0].supplier_name, "Toko B Makmur");
    assert!(matrix_qty10[0].is_cheapest);
    assert!(matrix_qty10[0].has_bulk_discount);
    assert!(matrix_qty10[0].bulk_applied);
    assert_eq!(matrix_qty10[0].effective_price, 148_750);
    assert_eq!(matrix_qty10[0].effective_total, 1_487_500);
}

#[tokio::test]
async fn test_auto_po_edit_history_and_revise_paid_order() {
    let pool = create_pool("sqlite::memory:").await.unwrap();
    let cust = CustomerRepo::upsert(
        &pool,
        None,
        None,
        "PT Auto PO",
        "Jl. Sudirman",
        "",
        "Samarinda",
        "0812345678",
        "Hendra",
        "0812345678",
        None,
        "",
    )
    .await
    .unwrap();
    let prod = ProductRepo::upsert(&pool, None, None, "Baut M10", "PCS", 10_000, 6_000)
        .await
        .unwrap();

    let order = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id,
            order_date: "2026-12-29".into(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "".into(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: prod.unit_code.clone(),
                qty: 5.0,
                unit_price: 10_000,
                unit_cost: 6_000,
                item_note: "".into(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();

    // 1. Auto-generate PO number when blank
    let po_detail = OrderRepo::record_po_received(
        &pool,
        &order.order.id,
        "",
        "2026-12-29",
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    assert_eq!(po_detail.order.po_number, "PO-2026-000001");

    // 2. Edit PO number and verify history
    let edited_po = OrderRepo::update_po_number(
        &pool,
        &order.order.id,
        "PO-CUST-8899",
        Some("2026-12-29"),
        None,
        "Owner",
    )
    .await
    .unwrap();
    assert_eq!(edited_po.order.po_number, "PO-CUST-8899");

    let hist = OrderRepo::list_po_history(&pool, &order.order.id)
        .await
        .unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].2, "PO-2026-000001");
    assert_eq!(hist[0].3, "PO-CUST-8899");
    assert_eq!(hist[1].3, "PO-2026-000001");

    // 3. Pay in full -> PAID, then revise item qty/price -> status reopens to PO_RECEIVED with remaining balance
    OrderRepo::record_payment(
        &pool,
        RecordPaymentInput {
            order_id: order.order.id.clone(),
            payment_date: "2026-12-29".into(),
            amount: 50_000,
            payment_type: PaymentType::Full,
            method: "TRANSFER".into(),
            bank_account_id: None,
            reference_no: "TRX-1".into(),
            notes: "".into(),
            idempotency_key: None,
        },
        None,
        "Owner",
    )
    .await
    .unwrap();

    let revised = OrderRepo::replace_order_items(
        &pool,
        &order.order.id,
        vec![CreateOrderItemInput {
            product_id: Some(prod.id),
            product_name: prod.name,
            unit_code: prod.unit_code,
            qty: 8.0,
            unit_price: 12_000,
            unit_cost: 6_000,
            item_note: "Revisi setelah selesai".into(),
        }],
        false,
        None,
        "Owner",
    )
    .await
    .unwrap();
    assert_eq!(revised.order.grand_total, 96_000);
    assert_eq!(revised.order.paid_amount, 50_000);
    assert_eq!(revised.order.remaining_amount, 46_000);
    assert_eq!(revised.order.payment_status, PaymentStatus::Partial);
    assert_eq!(revised.order.status, OrderStatus::PoReceived);
}

#[tokio::test]
async fn test_online_supplier_inquiry_rfq_and_password_persistence() {
    use selvy_infra::{
        AuthRepo, CreateInquiryInput, CreateInquiryItemInput, SubmitRfqItemInput,
        SubmitRfqResponseInput, SupplierInquiryRepo, SupplierQuoteRepo, SupplierRepo,
    };

    let pool = create_pool("sqlite::memory:").await.unwrap();

    // 1. Password persistence across simulated upgrade/restart
    AuthRepo::ensure_default_owner(&pool, "admin", "InitialPass123!", "Owner")
        .await
        .unwrap();
    let owner = AuthRepo::authenticate(&pool, "admin", "InitialPass123!")
        .await
        .unwrap()
        .expect("initial login ok");
    AuthRepo::change_password(
        &pool,
        &owner.id,
        "InitialPass123!",
        "CustomNewPass99!",
        None,
    )
    .await
    .unwrap();
    // Simulate app upgrade/restart running startup seeding again with old .env password
    let reseeded = AuthRepo::ensure_default_owner(&pool, "admin", "InitialPass123!", "Owner")
        .await
        .unwrap();
    assert!(!reseeded, "Startup must NOT overwrite existing admin");
    assert!(
        AuthRepo::authenticate(&pool, "admin", "CustomNewPass99!")
            .await
            .unwrap()
            .is_some(),
        "Updated password MUST persist after upgrade/restart"
    );
    assert!(
        AuthRepo::authenticate(&pool, "admin", "InitialPass123!")
            .await
            .unwrap()
            .is_none(),
        "Old initial password must no longer work"
    );

    // 2. Online Supplier Inquiry (RFQ) with 2 suppliers + ALL CAPS product auto-creation
    let sup_a = SupplierRepo::upsert(
        &pool,
        None,
        None,
        "Toko Sumber Jaya",
        "08111111111",
        "Samarinda",
        "Jl. A",
        "Pak A",
        "",
    )
    .await
    .unwrap();
    let sup_b = SupplierRepo::upsert(
        &pool,
        None,
        None,
        "Toko Makmur Abadi",
        "08222222222",
        "Balikpapan",
        "Jl. B",
        "Ibu B",
        "",
    )
    .await
    .unwrap();

    let inq_id = SupplierInquiryRepo::create_inquiry(
        &pool,
        CreateInquiryInput {
            title: "RFQ Oli Alat Berat".into(),
            inquiry_date: "2026-12-29".into(),
            deadline_date: "2027-01-05".into(),
            notes: "Mohon kirim harga terbaik".into(),
            items: vec![CreateInquiryItemInput {
                product_id: None,
                product_name: "oli hidrolik iso vg 46".into(),
                unit_code: "DRUM".into(),
                requested_qty: 10.0,
                item_note: "Drum 200L".into(),
            }],
            supplier_ids: vec![sup_a.id.clone(), sup_b.id.clone()],
            invite_all_suppliers: false,
        },
        "Staff Admin",
    )
    .await
    .unwrap();

    let detail = SupplierInquiryRepo::get_detail(
        &pool,
        &inq_id,
        "https://app.ptsilemdelapanjaya.com",
        "PT. SILEM DELAPAN JAYA",
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(detail.inquiry.rfq_no, "RFQ-2026-000001");
    assert_eq!(detail.items.len(), 1);
    assert_eq!(
        detail.items[0].product_name_snapshot,
        "OLI HIDROLIK ISO VG 46"
    );
    assert_eq!(detail.invites.len(), 2);

    let inv_a = detail
        .invites
        .iter()
        .find(|v| v.supplier_id == sup_a.id)
        .unwrap();
    let inv_b = detail
        .invites
        .iter()
        .find(|v| v.supplier_id == sup_b.id)
        .unwrap();
    assert_ne!(inv_a.public_token, inv_b.public_token);

    // 3. Isolated public view for Supplier A only exposes Supplier A
    let pub_a = SupplierInquiryRepo::get_public_by_token(&pool, &inv_a.public_token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pub_a.supplier_name, "Toko Sumber Jaya");
    assert_eq!(pub_a.items.len(), 1);

    // Supplier A submits normal price 5_000_000 without bulk discount
    let item_id = detail.items[0].id.clone();
    let sum_a = SupplierInquiryRepo::submit_public_response(
        &pool,
        &inv_a.public_token,
        SubmitRfqResponseInput {
            supplier_pic_name: "Pak A".into(),
            supplier_notes: "Ready stock".into(),
            items: vec![SubmitRfqItemInput {
                inquiry_item_id: item_id.clone(),
                unit_price: 5_000_000,
                bulk_min_qty: 0.0,
                bulk_discount_bps: 0,
                bulk_discount_amount: 0,
                notes: "Franco gudang".into(),
            }],
        },
    )
    .await
    .unwrap();
    assert_eq!(sum_a.synced_quotes_count, 1);

    // Supplier B submits 5_100_000 normal, BUT 10% bulk discount for qty >= 10 -> effective 4_590_000!
    let sum_b = SupplierInquiryRepo::submit_public_response(
        &pool,
        &inv_b.public_token,
        SubmitRfqResponseInput {
            supplier_pic_name: "Ibu B".into(),
            supplier_notes: "Diskon grosir aktif".into(),
            items: vec![SubmitRfqItemInput {
                inquiry_item_id: item_id.clone(),
                unit_price: 5_100_000,
                bulk_min_qty: 10.0,
                bulk_discount_bps: 1_000, // 10%
                bulk_discount_amount: 0,
                notes: "Gratis ongkir".into(),
            }],
        },
    )
    .await
    .unwrap();
    assert_eq!(sum_b.synced_quotes_count, 1);

    // 4. Verify internal comparison matrix picks Supplier B as cheapest at requested_qty = 10
    let detail_after = SupplierInquiryRepo::get_detail(
        &pool,
        &inq_id,
        "https://app.ptsilemdelapanjaya.com",
        "PT. SILEM DELAPAN JAYA",
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(detail_after.inquiry.response_count, 2);
    let best = detail_after.comparisons[0]
        .cheapest_offer
        .as_ref()
        .expect("cheapest offer must exist");
    assert_eq!(best.supplier_id, sup_b.id);
    assert_eq!(best.effective_price, 4_590_000);
    assert!(best.bulk_applied);

    // 5. Verify both supplier prices + bulk discount auto-synced into `supplier_price_quotes` (/purchases/compare)
    let comps = SupplierQuoteRepo::list_comparisons_for_qty(&pool, Some("ISO VG 46"), 10.0)
        .await
        .unwrap();
    assert_eq!(comps.len(), 1);
    assert_eq!(comps[0].quotes.len(), 2);
    assert_eq!(
        comps[0].cheapest_quote.as_ref().unwrap().effective_price,
        4_590_000
    );
}

#[tokio::test]
async fn test_surat_jalan_full_crud_edit_and_delete() {
    use selvy_domain::{
        CreatePartialDeliveryInput, CreatePartialDeliveryItemInput, UpdatePartialDeliveryInput,
    };

    let pool = create_pool("sqlite::memory:").await.unwrap();
    let cust = CustomerRepo::upsert(
        &pool,
        None,
        None,
        "PT. Uji Surat Jalan",
        "Jl. Merdeka",
        "Samarinda",
        "Samarinda",
        "08123456789",
        "Pak Uji",
        "08123456789",
        None,
        "",
    )
    .await
    .unwrap();

    let created = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-30".into(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "".into(),
            items: vec![CreateOrderItemInput {
                product_id: None,
                product_name: "BAN KAWAT R20".into(),
                unit_code: "SET".into(),
                qty: 10.0,
                unit_price: 5_000_000,
                unit_cost: 4_000_000,
                item_note: "".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();
    OrderRepo::record_po_received(
        &pool,
        &created.order.id,
        "PO-SJ-001",
        "2026-12-30",
        None,
        "Owner",
    )
    .await
    .unwrap();

    let oi_id = created.items[0].id.clone();

    // 1. Create batch 1 (6 SET) & batch 2 (4 SET)
    let d1 = OrderRepo::create_partial_delivery(
        &pool,
        &created.order.id,
        CreatePartialDeliveryInput {
            delivery_date: "2026-12-30".into(),
            delivered_at: Some("2026-12-30".into()),
            sender_name: "Supir A".into(),
            receiver_name: "Gudang 1".into(),
            notes: "Tahap 1".into(),
            items: vec![CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 6.0,
                item_note: "Batch 1".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();

    let d2 = OrderRepo::create_partial_delivery(
        &pool,
        &created.order.id,
        CreatePartialDeliveryInput {
            delivery_date: "2026-12-30".into(),
            delivered_at: Some("2026-12-30".into()),
            sender_name: "Supir B".into(),
            receiver_name: "Gudang 2".into(),
            notes: "Tahap 2".into(),
            items: vec![CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 4.0,
                item_note: "Batch 2".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();

    // 2. Edit batch 1: over-delivery (7 + 4 = 11 > 10) must be rejected
    let over = OrderRepo::update_partial_delivery(
        &pool,
        &created.order.id,
        &d1.delivery.id,
        UpdatePartialDeliveryInput {
            do_no: "DO-2026-000001".into(),
            delivery_date: "2026-12-30".into(),
            delivered_at: Some("2026-12-30".into()),
            sender_name: "Supir Revisi".into(),
            receiver_name: "Gudang Revisi".into(),
            notes: "Over".into(),
            items: vec![CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 7.0,
                item_note: "".into(),
            }],
        },
        None,
        "Owner",
    )
    .await;
    assert!(over.is_err(), "Over-delivery edit must fail");

    // 3. Edit batch 1 validly: reduce to 5 SET, change driver & do_no -> status reverts to DELIVERING because 1 SET remains!
    OrderRepo::update_partial_delivery(
        &pool,
        &created.order.id,
        &d1.delivery.id,
        UpdatePartialDeliveryInput {
            do_no: "DO-2026-000099".into(),
            delivery_date: "2026-12-30".into(),
            delivered_at: Some("2026-12-30".into()),
            sender_name: "Pak Supir Baru".into(),
            receiver_name: "Pak Penerima Baru".into(),
            notes: "Revisi qty 5".into(),
            items: vec![CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 5.0,
                item_note: "Revisi 5 SET".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();

    let after_edit = OrderRepo::get_detail(&pool, &created.order.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_edit.deliveries[0].delivery.do_no, "DO-2026-000099");
    assert_eq!(
        after_edit.deliveries[0].delivery.sender_name,
        "Pak Supir Baru"
    );
    assert!((after_edit.items[0].qty_delivered - 9.0).abs() < 0.001);
    assert!(after_edit.has_remaining_delivery());
    assert_eq!(after_edit.order.status, OrderStatus::Delivering);

    // 4. Delete batch 2 -> remaining becomes 5 SET, only 1 delivery remains
    let deleted_no = OrderRepo::delete_partial_delivery(
        &pool,
        &created.order.id,
        &d2.delivery.id,
        None,
        "Owner",
    )
    .await
    .unwrap();
    assert_eq!(deleted_no, d2.delivery.do_no);

    let after_del = OrderRepo::get_detail(&pool, &created.order.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_del.deliveries.len(), 1);
    assert!((after_del.items[0].qty_delivered - 5.0).abs() < 0.001);
    assert_eq!(after_del.order.do_no.as_deref(), Some("DO-2026-000099"));

    // 5. Delete batch 1 -> 0 deliveries, order status cleanly returns to PO_RECEIVED
    OrderRepo::delete_partial_delivery(&pool, &created.order.id, &d1.delivery.id, None, "Owner")
        .await
        .unwrap();
    let after_del_all = OrderRepo::get_detail(&pool, &created.order.id)
        .await
        .unwrap()
        .unwrap();
    assert!(after_del_all.deliveries.is_empty());
    assert_eq!(after_del_all.order.do_no, None);
    assert_eq!(after_del_all.order.status, OrderStatus::PoReceived);
}

#[tokio::test]
async fn test_stock_ledger_purchase_delivery_and_adjustment_opname() {
    use selvy_domain::{
        CreatePartialDeliveryInput, CreatePartialDeliveryItemInput, CreatePurchaseInput,
        CreatePurchaseItemInput, UpdatePartialDeliveryInput,
    };
    use selvy_infra::{
        CreateStockAdjustmentInput, CreateStockAdjustmentItemInput, PurchaseRepo,
        StockLedgerFilter, StockRepo,
    };

    let pool = create_pool("sqlite::memory:").await.unwrap();

    let cust = CustomerRepo::upsert(
        &pool,
        None,
        None,
        "PT. Gudang Sentosa",
        "Jl. Industri 10",
        "",
        "Samarinda",
        "081200001111",
        "Pak Andi",
        "081200001111",
        None,
        "",
    )
    .await
    .unwrap();

    let prod = ProductRepo::upsert(
        &pool,
        None,
        Some("STK-001"),
        "OLI HIDROLIK AW 68",
        "PAIL",
        1_200_000,
        800_000,
    )
    .await
    .unwrap();
    assert!((prod.stock_qty - 0.0).abs() < 1e-6);

    // 1. Opening stock (+20) via Stock Adjustment
    let adj_open = StockRepo::create_adjustment(
        &pool,
        CreateStockAdjustmentInput {
            adjustment_date: "2026-12-30".into(),
            adjustment_type: "OPENING".into(),
            reason: "Stok Awal Gudang".into(),
            notes: "Hitungan awal".into(),
            items: vec![CreateStockAdjustmentItemInput {
                product_id: prod.id.clone(),
                input_qty: 20.0,
                item_note: "Rak A1".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();
    assert_eq!(adj_open.adjustment.adjustment_no, "ADJ-2026-000001");
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 20.0).abs() < 1e-6);

    // 2. Purchase received (+15 -> 35), then cancelled (-15 -> 20)
    let pur1 = PurchaseRepo::create_purchase(
        &pool,
        CreatePurchaseInput {
            supplier_id: None,
            supplier_name: "TOKO OLI MAKMUR".into(),
            supplier_invoice_no: "INV-SUP-100".into(),
            purchase_date: "2026-12-30".into(),
            tax_rate_bps: 0,
            mark_received: true,
            notes: "".into(),
            items: vec![CreatePurchaseItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: "PAIL".into(),
                qty: 15.0,
                unit_cost: 800_000,
                item_note: "".into(),
            }],
        },
        "Staff Admin",
    )
    .await
    .unwrap();
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 35.0).abs() < 1e-6);

    PurchaseRepo::cancel_purchase(&pool, &pur1.purchase.id)
        .await
        .unwrap();
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 20.0).abs() < 1e-6);

    // 3. Purchase ordered then mark_received (+10 -> 30)
    let pur2 = PurchaseRepo::create_purchase(
        &pool,
        CreatePurchaseInput {
            supplier_id: None,
            supplier_name: "TOKO OLI MAKMUR".into(),
            supplier_invoice_no: "INV-SUP-101".into(),
            purchase_date: "2026-12-30".into(),
            tax_rate_bps: 0,
            mark_received: false,
            notes: "".into(),
            items: vec![CreatePurchaseItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: "PAIL".into(),
                qty: 10.0,
                unit_cost: 800_000,
                item_note: "".into(),
            }],
        },
        "Staff Admin",
    )
    .await
    .unwrap();
    // Still 20 while ORDERED
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 20.0).abs() < 1e-6);

    PurchaseRepo::mark_received(&pool, &pur2.purchase.id)
        .await
        .unwrap();
    // Idempotent second call must NOT double-post
    PurchaseRepo::mark_received(&pool, &pur2.purchase.id)
        .await
        .unwrap();
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 30.0).abs() < 1e-6);

    // 4. Order -> PO -> Surat Jalan (-8 -> 22) -> Edit SJ to 5 (+3 -> 25) -> Delete SJ (+5 -> 30)
    let ord = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-30".into(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "".into(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: "PAIL".into(),
                qty: 10.0,
                unit_price: 1_200_000,
                unit_cost: 800_000,
                item_note: "".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();
    let oi_id = ord.items[0].id.clone();
    OrderRepo::record_po_received(
        &pool,
        &ord.order.id,
        "PO-STK-01",
        "2026-12-30",
        None,
        "Owner",
    )
    .await
    .unwrap();

    let do1 = OrderRepo::create_partial_delivery(
        &pool,
        &ord.order.id,
        CreatePartialDeliveryInput {
            delivery_date: "2026-12-30".into(),
            delivered_at: None,
            sender_name: "Supir A".into(),
            receiver_name: "Gudang B".into(),
            notes: "".into(),
            items: vec![CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 8.0,
                item_note: "".into(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 22.0).abs() < 1e-6);

    OrderRepo::update_partial_delivery(
        &pool,
        &ord.order.id,
        &do1.delivery.id,
        UpdatePartialDeliveryInput {
            do_no: do1.delivery.do_no.clone(),
            delivery_date: "2026-12-30".into(),
            delivered_at: None,
            sender_name: "Supir A".into(),
            receiver_name: "Gudang B".into(),
            notes: "Revisi qty 5".into(),
            items: vec![CreatePartialDeliveryItemInput {
                order_item_id: oi_id.clone(),
                qty_delivered: 5.0,
                item_note: "".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 25.0).abs() < 1e-6);

    OrderRepo::delete_partial_delivery(&pool, &ord.order.id, &do1.delivery.id, None, "Owner")
        .await
        .unwrap();
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 30.0).abs() < 1e-6);

    // 5. Stock Adjustment DAMAGED (-4 -> 26)
    let adj_dmg = StockRepo::create_adjustment(
        &pool,
        CreateStockAdjustmentInput {
            adjustment_date: "2026-12-30".into(),
            adjustment_type: "DAMAGED".into(),
            reason: "Pail Bocor".into(),
            notes: "".into(),
            items: vec![CreateStockAdjustmentItemInput {
                product_id: prod.id.clone(),
                input_qty: 4.0,
                item_note: "Bocor".into(),
            }],
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    assert_eq!(adj_dmg.adjustment.adjustment_no, "ADJ-2026-000002");
    assert_eq!(adj_dmg.adjustment.total_value_impact, -3_200_000);
    let p = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert!((p.stock_qty - 26.0).abs() < 1e-6);

    // 6. Stock Opname (Physical Count = 21 => delta = -5 -> 21)
    let adj_opn = StockRepo::create_adjustment(
        &pool,
        CreateStockAdjustmentInput {
            adjustment_date: "2026-12-30".into(),
            adjustment_type: "OPNAME".into(),
            reason: "Opname Akhir Tahun".into(),
            notes: "Audit fisik".into(),
            items: vec![CreateStockAdjustmentItemInput {
                product_id: prod.id.clone(),
                input_qty: 21.0,
                item_note: "Hitungan fisik 21 pail".into(),
            }],
        },
        None,
        "Owner",
    )
    .await
    .unwrap();
    assert_eq!(adj_opn.adjustment.adjustment_no, "ADJ-2026-000003");
    assert!((adj_opn.items[0].qty_before - 26.0).abs() < 1e-6);
    assert!((adj_opn.items[0].qty_delta - (-5.0)).abs() < 1e-6);
    assert!((adj_opn.items[0].qty_after - 21.0).abs() < 1e-6);

    // 7. Reconcile ledger sum == products.stock_qty == 21.0 & check min stock status + summary valuation
    let reconciled = StockRepo::reconcile_product_stock(&pool, &prod.id)
        .await
        .unwrap();
    assert!((reconciled - 21.0).abs() < 1e-6);

    StockRepo::update_product_stock_settings(&pool, &prod.id, 25.0, true)
        .await
        .unwrap();
    let p_final = ProductRepo::get_by_id(&pool, &prod.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p_final.stock_status_code(), "LOW");
    assert_eq!(p_final.stock_valuation(), 21 * 800_000);

    let summary = StockRepo::summary(&pool).await.unwrap();
    assert_eq!(summary.total_tracked_skus, 1);
    assert_eq!(summary.low_stock_count, 1);
    assert_eq!(summary.total_valuation, 21 * 800_000);
    assert_eq!(summary.total_adjustments, 3);

    let ledger = StockRepo::list_ledger(
        &pool,
        &StockLedgerFilter {
            product_id: Some(prod.id.clone()),
            limit: 50,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        ledger.len(),
        9,
        "Every stock movement must have an immutable ledger entry"
    );
}

#[tokio::test]
async fn test_superadmin_auto_login_impersonation_and_return() {
    let pool = create_pool("sqlite::memory:").await.unwrap();

    selvy_infra::AuthRepo::ensure_hidden_superuser(
        &pool,
        "jefry.m95@gmail.com",
        "SuperSecret99!",
        "Jefri (Superadmin)",
    )
    .await
    .unwrap();
    selvy_infra::AuthRepo::ensure_default_owner(&pool, "admin", "AdminPass99!", "Owner Utama")
        .await
        .unwrap();
    selvy_infra::AuthRepo::ensure_default_staff_admin(
        &pool,
        "staff_admin",
        "StaffPass99!",
        "Staff Operasional",
    )
    .await
    .unwrap();

    let su = selvy_infra::AuthRepo::authenticate(&pool, "jefry.m95@gmail.com", "SuperSecret99!")
        .await
        .unwrap()
        .unwrap();
    let owner = selvy_infra::AuthRepo::authenticate(&pool, "admin", "AdminPass99!")
        .await
        .unwrap()
        .unwrap();
    let staff = selvy_infra::AuthRepo::authenticate(&pool, "staff_admin", "StaffPass99!")
        .await
        .unwrap()
        .unwrap();

    assert!(su.is_superadmin());
    assert!(!owner.is_superadmin());
    assert!(!staff.is_superadmin());

    // Regular Owner MUST be rejected from creating an impersonation session
    let denied =
        selvy_infra::AuthRepo::create_impersonation_session(&pool, &staff.id, &owner.id, 12).await;
    assert!(
        denied.is_err(),
        "Regular Owner must NOT be allowed to impersonate users"
    );

    // Hidden Superadmin CAN auto-login as Staff Admin
    let (imp_token, target) =
        selvy_infra::AuthRepo::create_impersonation_session(&pool, &staff.id, &su.id, 12)
            .await
            .unwrap();
    assert_eq!(target.username, "staff_admin");

    let loaded = selvy_infra::AuthRepo::get_user_by_session(&pool, &imp_token)
        .await
        .unwrap()
        .expect("impersonation session must resolve");
    assert_eq!(loaded.username, "staff_admin");
    assert_eq!(loaded.role_code, "STAFF_ADMIN");
    assert!(!loaded.is_superadmin());
    assert!(loaded.is_impersonating());
    assert_eq!(
        loaded.impersonated_by_name.as_deref(),
        Some("Jefri (Superadmin)")
    );

    // Returning to Superadmin invalidates impersonation session and restores Superadmin session
    let (restored_token, restored_su) =
        selvy_infra::AuthRepo::stop_impersonation_session(&pool, &imp_token, 72)
            .await
            .unwrap()
            .expect("must restore superadmin session");
    assert_eq!(restored_su.id, su.id);
    assert!(restored_su.is_superadmin());

    // Old impersonation token is deleted
    assert!(
        selvy_infra::AuthRepo::get_user_by_session(&pool, &imp_token)
            .await
            .unwrap()
            .is_none()
    );

    let restored_loaded = selvy_infra::AuthRepo::get_user_by_session(&pool, &restored_token)
        .await
        .unwrap()
        .unwrap();
    assert!(restored_loaded.is_superadmin());
    assert!(!restored_loaded.is_impersonating());
}

#[tokio::test]
async fn test_customer_and_supplier_payment_full_crud() {
    use selvy_domain::{
        CreatePurchaseInput, CreatePurchaseItemInput, PaymentStatus, PaymentType,
        RecordPaymentInput, RecordPurchasePaymentInput,
    };
    use selvy_infra::PurchaseRepo;

    let pool = create_pool("sqlite::memory:").await.unwrap();

    // 1. Customer Order Payment CRUD (Record -> Edit -> Delete)
    let cust = CustomerRepo::upsert(
        &pool,
        None,
        None,
        "PT. Bayar Lancar",
        "Jl. Merdeka 1",
        "",
        "Samarinda",
        "081234567890",
        "Ibu Dina",
        "081234567890",
        None,
        "",
    )
    .await
    .unwrap();
    let prod = ProductRepo::upsert(
        &pool,
        None,
        None,
        "OLI MESIN 15W-40",
        "DRUM",
        5_000_000,
        3_500_000,
    )
    .await
    .unwrap();

    let ord = OrderRepo::create_order(
        &pool,
        CreateOrderInput {
            customer_id: cust.id.clone(),
            order_date: "2026-12-30".into(),
            tax_rate_bps: 0,
            dp_percent_bps: 0,
            explicit_dp_amount: None,
            notes: "".into(),
            items: vec![CreateOrderItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: "DRUM".into(),
                qty: 2.0,
                unit_price: 5_000_000,
                unit_cost: 3_500_000,
                item_note: "".into(),
            }],
        },
        None,
        "Admin",
    )
    .await
    .unwrap();
    OrderRepo::record_po_received(
        &pool,
        &ord.order.id,
        "PO-PAY-01",
        "2026-12-30",
        None,
        "Admin",
    )
    .await
    .unwrap();

    // Record wrong full payment (10jt -> PAID)
    let paid = OrderRepo::record_payment(
        &pool,
        RecordPaymentInput {
            order_id: ord.order.id.clone(),
            payment_date: "2026-12-30".into(),
            amount: 10_000_000,
            payment_type: PaymentType::Full,
            method: "TRANSFER".into(),
            bank_account_id: None,
            reference_no: "TRF-WRONG".into(),
            notes: "Salah input".into(),
            idempotency_key: None,
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    assert_eq!(paid.order.status, OrderStatus::Paid);
    assert_eq!(paid.order.payment_status, PaymentStatus::Paid);
    assert_eq!(paid.order.remaining_amount, 0);
    let pay_id = paid.payments[0].id.clone();

    // Edit payment down to 4jt -> status cleanly reverts from PAID to PO_RECEIVED and PARTIAL!
    let edited = OrderRepo::update_payment(
        &pool,
        &ord.order.id,
        &pay_id,
        RecordPaymentInput {
            order_id: ord.order.id.clone(),
            payment_date: "2026-12-29".into(),
            amount: 4_000_000,
            payment_type: PaymentType::Dp,
            method: "TUNAI".into(),
            bank_account_id: None,
            reference_no: "KW-001".into(),
            notes: "Koreksi DP 4jt".into(),
            idempotency_key: None,
        },
        None,
        "Staff Admin",
    )
    .await
    .unwrap();
    assert_eq!(edited.order.status, OrderStatus::PoReceived);
    assert_eq!(edited.order.payment_status, PaymentStatus::Partial);
    assert_eq!(edited.order.paid_amount, 4_000_000);
    assert_eq!(edited.order.remaining_amount, 6_000_000);
    assert_eq!(edited.payments[0].method, "TUNAI");
    assert_eq!(edited.payments[0].reference_no, "KW-001");

    // Delete payment -> paid becomes 0, UNPAID, remaining 10jt
    let deleted = OrderRepo::delete_payment(&pool, &ord.order.id, &pay_id, None, "Owner")
        .await
        .unwrap();
    assert!(deleted.payments.is_empty());
    assert_eq!(deleted.order.paid_amount, 0);
    assert_eq!(deleted.order.remaining_amount, 10_000_000);
    assert_eq!(deleted.order.payment_status, PaymentStatus::Unpaid);

    // 2. Supplier Purchase Payment CRUD (Record -> Edit -> Delete)
    let pur = PurchaseRepo::create_purchase(
        &pool,
        CreatePurchaseInput {
            supplier_id: None,
            supplier_name: "TOKO SUMBER OLI".into(),
            supplier_invoice_no: "INV-SUP-99".into(),
            purchase_date: "2026-12-30".into(),
            tax_rate_bps: 0,
            mark_received: true,
            notes: "".into(),
            items: vec![CreatePurchaseItemInput {
                product_id: Some(prod.id.clone()),
                product_name: prod.name.clone(),
                unit_code: "DRUM".into(),
                qty: 2.0,
                unit_cost: 3_500_000,
                item_note: "".into(),
            }],
        },
        "Staff Admin",
    )
    .await
    .unwrap();

    PurchaseRepo::record_payment(
        &pool,
        &pur.purchase.id,
        RecordPurchasePaymentInput {
            payment_date: "2026-12-30".into(),
            amount: 7_000_000,
            method: "TRANSFER".into(),
            reference_no: "TRF-SUP-1".into(),
            notes: "Lunas".into(),
        },
        "Staff Admin",
    )
    .await
    .unwrap();
    let p_det = PurchaseRepo::get_detail(&pool, &pur.purchase.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p_det.purchase.payment_status, "PAID");
    let pp_id = p_det.payments[0].id.clone();

    // Edit supplier payment 7jt -> 3jt (PARTIAL, remaining 4jt)
    PurchaseRepo::update_payment(
        &pool,
        &pur.purchase.id,
        &pp_id,
        RecordPurchasePaymentInput {
            payment_date: "2026-12-29".into(),
            amount: 3_000_000,
            method: "GIRO".into(),
            reference_no: "BG-009".into(),
            notes: "Koreksi DP supplier".into(),
        },
    )
    .await
    .unwrap();
    let p_edited = PurchaseRepo::get_detail(&pool, &pur.purchase.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p_edited.purchase.payment_status, "PARTIAL");
    assert_eq!(p_edited.purchase.paid_amount, 3_000_000);
    assert_eq!(p_edited.purchase.remaining_amount, 4_000_000);
    assert_eq!(p_edited.payments[0].method, "GIRO");

    // Delete supplier payment -> UNPAID, remaining 7jt
    PurchaseRepo::delete_payment(&pool, &pur.purchase.id, &pp_id)
        .await
        .unwrap();
    let p_del = PurchaseRepo::get_detail(&pool, &pur.purchase.id)
        .await
        .unwrap()
        .unwrap();
    assert!(p_del.payments.is_empty());
    assert_eq!(p_del.purchase.payment_status, "UNPAID");
    assert_eq!(p_del.purchase.paid_amount, 0);
    assert_eq!(p_del.purchase.remaining_amount, 7_000_000);
}
