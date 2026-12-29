use rust_xlsxwriter::{Color, Format, Workbook};
use selvy_domain::Order;

pub fn export_orders_xlsx(sheet_title: &str, orders: &[Order]) -> anyhow::Result<Vec<u8>> {
    export_orders_xlsx_filtered(sheet_title, orders, true)
}

pub fn export_orders_xlsx_filtered(
    sheet_title: &str,
    orders: &[Order],
    include_profit: bool,
) -> anyhow::Result<Vec<u8>> {
    let mut workbook = Workbook::new();
    let worksheet = workbook.add_worksheet();
    let safe_name: String = sheet_title.chars().take(31).collect();
    worksheet.set_name(&safe_name)?;

    let header_fmt = Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0x0F172A))
        .set_font_color(Color::White);
    let money_fmt = Format::new().set_num_format("\"Rp\"#,##0");

    let mut headers = vec![
        "Tgl Order",
        "No Penawaran",
        "No Invoice",
        "No Surat Jalan",
        "No PO Customer",
        "Customer",
        "Status Order",
        "Status Bayar",
        "Subtotal",
        "PPN",
        "Grand Total",
        "DP",
        "Terbayar",
        "Sisa Tagihan",
    ];
    if include_profit {
        headers.push("HPP (COGS)");
        headers.push("Profit");
    }

    for (col, h) in headers.iter().enumerate() {
        worksheet.write_string_with_format(0, col as u16, *h, &header_fmt)?;
    }

    for (idx, o) in orders.iter().enumerate() {
        let row = (idx + 1) as u32;
        worksheet.write_string(row, 0, &o.order_date)?;
        worksheet.write_string(row, 1, &o.quotation_no)?;
        worksheet.write_string(row, 2, o.invoice_no.as_deref().unwrap_or("-"))?;
        worksheet.write_string(row, 3, o.do_no.as_deref().unwrap_or("-"))?;
        worksheet.write_string(row, 4, &o.po_number)?;
        worksheet.write_string(row, 5, &o.customer_name)?;
        worksheet.write_string(row, 6, o.status.label_id())?;
        worksheet.write_string(row, 7, o.payment_status.label_id())?;
        worksheet.write_number_with_format(row, 8, o.subtotal_amount as f64, &money_fmt)?;
        worksheet.write_number_with_format(row, 9, o.tax_amount as f64, &money_fmt)?;
        worksheet.write_number_with_format(row, 10, o.grand_total as f64, &money_fmt)?;
        worksheet.write_number_with_format(row, 11, o.dp_amount as f64, &money_fmt)?;
        worksheet.write_number_with_format(row, 12, o.paid_amount as f64, &money_fmt)?;
        worksheet.write_number_with_format(row, 13, o.remaining_amount as f64, &money_fmt)?;
        if include_profit {
            worksheet.write_number_with_format(row, 14, o.total_cogs as f64, &money_fmt)?;
            worksheet.write_number_with_format(row, 15, o.total_profit as f64, &money_fmt)?;
        }
    }

    worksheet.autofit();
    Ok(workbook.save_to_buffer()?)
}
