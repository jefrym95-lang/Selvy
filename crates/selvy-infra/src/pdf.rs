use anyhow::Context;
use chrono::{NaiveDate, Utc};
use printpdf::{
    BuiltinFont, Color, IndirectFontRef, Line, LineCapStyle, LineJoinStyle, Mm, PdfDocument,
    PdfLayerReference, Point, Rgb,
};
use selvy_domain::{
    BankAccount, CompanySettings, OrderDetail, format_bps_percent, format_date_id, format_idr,
};
use std::io::BufWriter;

use crate::signature_path::OWNER_SIGNATURE_POINTS;

const PAGE_W: f32 = 210.0;
const PAGE_H: f32 = 297.0;
const MARGIN_L: f32 = 16.0;
const MARGIN_R: f32 = 194.0;
const BOTTOM_LIMIT: f32 = 24.0;

fn sanitize_ascii(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{2013}' | '\u{2014}' => '-',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{00a0}' => ' ',
            c if c.is_ascii() => c,
            _ => ' ',
        })
        .collect()
}

fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let clean = sanitize_ascii(text);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in clean.split_whitespace() {
        if current.is_empty() {
            if word.len() > max_chars {
                for chunk in word.as_bytes().chunks(max_chars) {
                    lines.push(String::from_utf8_lossy(chunk).to_string());
                }
            } else {
                current.push_str(word);
            }
        } else if current.len() + 1 + word.len() <= max_chars {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(current);
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn format_qty(qty: f64) -> String {
    if (qty - qty.round()).abs() < 1e-6 {
        format!("{}", qty.round() as i64)
    } else {
        format!("{qty:.2}")
    }
}

fn draw_hline(layer: &PdfLayerReference, x1: f32, x2: f32, y: f32, thickness: f32) {
    layer.set_outline_thickness(thickness);
    layer.set_outline_color(Color::Rgb(Rgb::new(0.0, 0.0, 0.0, None)));
    let line = Line {
        points: vec![
            (Point::new(Mm(x1), Mm(y)), false),
            (Point::new(Mm(x2), Mm(y)), false),
        ],
        is_closed: false,
    };
    layer.add_line(line);
}

fn draw_owner_signature(
    layer: &PdfLayerReference,
    left_x_mm: f32,
    bottom_y_mm: f32,
    width_mm: f32,
) {
    let height_mm = width_mm * (124.0 / 184.0);
    let pt_per_svg_unit = (width_mm * 2.83465) / 184.0;
    layer.set_outline_color(Color::Rgb(Rgb::new(0.06, 0.09, 0.16, None)));
    layer.set_line_cap_style(LineCapStyle::Round);
    layer.set_line_join_style(LineJoinStyle::Round);

    for pair in OWNER_SIGNATURE_POINTS.windows(2) {
        let (x0, y0, w0) = pair[0];
        let (x1, y1, w1) = pair[1];
        let avg_w = ((w0 + w1) * 0.5 * pt_per_svg_unit).max(0.35);
        layer.set_outline_thickness(avg_w);
        let p0 = Point::new(
            Mm(left_x_mm + x0 * width_mm),
            Mm(bottom_y_mm + (1.0 - y0) * height_mm),
        );
        let p1 = Point::new(
            Mm(left_x_mm + x1 * width_mm),
            Mm(bottom_y_mm + (1.0 - y1) * height_mm),
        );
        layer.add_line(Line {
            points: vec![(p0, false), (p1, false)],
            is_closed: false,
        });
    }

    layer.set_outline_color(Color::Rgb(Rgb::new(0.0, 0.0, 0.0, None)));
    layer.set_outline_thickness(0.5);
}

fn draw_circle_ring(layer: &PdfLayerReference, cx: f32, cy: f32, r: f32, thickness: f32) {
    const SEGMENTS: usize = 48;
    let mut pts = Vec::with_capacity(SEGMENTS + 1);
    for i in 0..=SEGMENTS {
        let theta = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
        pts.push((
            Point::new(Mm(cx + r * theta.cos()), Mm(cy + r * theta.sin())),
            false,
        ));
    }
    layer.set_outline_thickness(thickness);
    layer.add_line(Line {
        points: pts,
        is_closed: true,
    });
}

fn draw_company_stamp_pdf(
    layer: &PdfLayerReference,
    bold: &IndirectFontRef,
    cx: f32,
    cy: f32,
    r: f32,
    company: &CompanySettings,
) {
    let stamp_blue = Color::Rgb(Rgb::new(0.11, 0.31, 0.84, None));
    layer.set_outline_color(stamp_blue.clone());
    layer.set_fill_color(stamp_blue);

    draw_circle_ring(layer, cx, cy, r, 1.35);
    draw_circle_ring(layer, cx, cy, r - 1.3, 0.45);
    draw_circle_ring(layer, cx, cy, r * 0.62, 0.55);

    let short_name: String = sanitize_ascii(&company.company_name)
        .to_uppercase()
        .chars()
        .take(22)
        .collect();
    let sub_raw = if company.stamp_subtext.trim().is_empty() {
        company.city.as_str()
    } else {
        company.stamp_subtext.as_str()
    };
    let sub_txt: String = sanitize_ascii(sub_raw)
        .to_uppercase()
        .chars()
        .take(16)
        .collect();
    let initials: String = sanitize_ascii(&company.company_name)
        .split_whitespace()
        .filter(|w| {
            !w.eq_ignore_ascii_case("PT.")
                && !w.eq_ignore_ascii_case("PT")
                && !w.eq_ignore_ascii_case("CV.")
                && !w.eq_ignore_ascii_case("CV")
        })
        .filter_map(|w| w.chars().next())
        .take(4)
        .collect::<String>()
        .to_uppercase();
    let badge = if initials.is_empty() {
        "SDJ".to_string()
    } else {
        initials
    };

    let badge_w = (badge.len() as f32) * 2.1;
    layer.use_text(badge, 9.5, Mm(cx - badge_w * 0.5), Mm(cy - 1.4), bold);

    let top_size = if short_name.len() > 18 { 4.3 } else { 4.8 };
    let top_w = (short_name.len() as f32) * (top_size * 0.21);
    layer.use_text(
        short_name,
        top_size,
        Mm(cx - top_w * 0.5),
        Mm(cy + r * 0.68),
        bold,
    );

    let sub_w = (sub_txt.len() as f32) * 1.1;
    layer.use_text(sub_txt, 4.8, Mm(cx - sub_w * 0.5), Mm(cy - r * 0.80), bold);

    let black = Color::Rgb(Rgb::new(0.0, 0.0, 0.0, None));
    layer.set_outline_color(black.clone());
    layer.set_fill_color(black);
    layer.set_outline_thickness(0.5);
}

fn draw_header(
    layer: &PdfLayerReference,
    bold: &IndirectFontRef,
    reg: &IndirectFontRef,
    company: &CompanySettings,
    doc_title: &str,
) -> f32 {
    layer.set_fill_color(Color::Rgb(Rgb::new(0.0, 0.0, 0.0, None)));
    layer.use_text(
        sanitize_ascii(&company.company_name),
        15.0,
        Mm(MARGIN_L),
        Mm(280.0),
        bold,
    );
    layer.set_fill_color(Color::Rgb(Rgb::new(0.0, 0.0, 0.0, None)));
    layer.use_text(
        sanitize_ascii(&company.business_desc),
        8.5,
        Mm(MARGIN_L),
        Mm(275.0),
        reg,
    );
    layer.use_text(
        sanitize_ascii(&format!(
            "{} | Telp: {} | Email: {}",
            company.address, company.phone, company.email
        )),
        8.0,
        Mm(MARGIN_L),
        Mm(270.8),
        reg,
    );
    draw_hline(layer, MARGIN_L, MARGIN_R, 267.5, 1.4);
    draw_hline(layer, MARGIN_L, MARGIN_R, 266.5, 0.4);

    layer.set_fill_color(Color::Rgb(Rgb::new(0.0, 0.0, 0.0, None)));
    layer.use_text(doc_title, 13.0, Mm(MARGIN_L), Mm(258.5), bold);
    layer.set_fill_color(Color::Rgb(Rgb::new(0.0, 0.0, 0.0, None)));
    252.0
}

fn doc_date_string(company: &CompanySettings, date_str: Option<&str>) -> String {
    let d = date_str
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .unwrap_or_else(|| Utc::now().date_naive());
    format!("{}, {}", sanitize_ascii(&company.city), format_date_id(d))
}

pub fn generate_quotation_pdf(
    detail: &OrderDetail,
    company: &CompanySettings,
    banks: &[BankAccount],
) -> anyhow::Result<Vec<u8>> {
    let (doc, page1, layer1) = PdfDocument::new(
        format!("Surat Penawaran {}", detail.order.quotation_no),
        Mm(PAGE_W),
        Mm(PAGE_H),
        "Layer 1",
    );
    let font_reg = doc.add_builtin_font(BuiltinFont::Helvetica)?;
    let font_bold = doc.add_builtin_font(BuiltinFont::HelveticaBold)?;
    let mut layer = doc.get_page(page1).get_layer(layer1);

    let is_approved = detail.order.approval_status == "APPROVED";
    let pdf_title = if is_approved {
        "SURAT PENAWARAN"
    } else if detail.order.approval_status == "REJECTED" {
        "DITOLAK / REVISI"
    } else {
        "DRAFT PENAWARAN"
    };
    let mut y = draw_header(&layer, &font_bold, &font_reg, company, pdf_title);

    if !is_approved {
        let notice = if detail.order.approval_status == "REJECTED" {
            "[DITOLAK / REVISI] Penawaran ini ditolak Owner dan TIDAK BERLAKU resmi."
        } else {
            "[DRAFT - BELUM ACC OWNER] Belum disetujui Owner, tidak berlaku sebagai penawaran resmi."
        };
        layer.use_text(notice, 8.5, Mm(MARGIN_L), Mm(y), &font_bold);
        y -= 5.5;
    }

    // Document meta
    let q_line = format!(
        "No. Penawaran : {}",
        sanitize_ascii(&detail.order.quotation_no)
    );
    let q_font = if q_line.len() > 42 {
        7.5
    } else if q_line.len() > 34 {
        8.5
    } else {
        9.5
    };
    layer.use_text(q_line, q_font, Mm(MARGIN_L), Mm(y), &font_bold);
    layer.use_text(
        doc_date_string(
            company,
            detail
                .order
                .quotation_sent_at
                .as_deref()
                .or(Some(&detail.order.order_date)),
        ),
        9.5,
        Mm(132.0),
        Mm(y),
        &font_reg,
    );
    y -= 5.0;
    layer.use_text(
        "Hal           : Penawaran Harga",
        9.5,
        Mm(MARGIN_L),
        Mm(y),
        &font_reg,
    );
    y -= 9.0;

    layer.use_text("Kepada Yth :", 9.5, Mm(MARGIN_L), Mm(y), &font_reg);
    y -= 4.8;
    layer.use_text(
        sanitize_ascii(&detail.order.customer_name),
        10.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_bold,
    );
    y -= 4.8;
    let city = if detail.order.customer_city.trim().is_empty() {
        "Tempat".to_string()
    } else {
        sanitize_ascii(&detail.order.customer_city)
    };
    layer.use_text(format!("Di - {city}"), 9.5, Mm(MARGIN_L), Mm(y), &font_reg);
    y -= 8.0;

    let q_intro = if company.quotation_intro.trim().is_empty() {
        format!(
            "Dengan hormat, melalui surat ini kami dari {} bermaksud memberikan penawaran harga sebagai berikut:",
            company.company_name
        )
    } else {
        company.quotation_intro.clone()
    };
    for line in wrap_text(&q_intro, 92) {
        layer.use_text(line, 9.0, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 4.5;
    }
    y -= 3.0;

    // Table header helper
    let draw_table_hdr = |l: &PdfLayerReference, y_pos: f32| -> f32 {
        draw_hline(l, MARGIN_L, MARGIN_R, y_pos + 3.5, 0.8);
        l.use_text("No", 8.5, Mm(17.0), Mm(y_pos), &font_bold);
        l.use_text("Nama Barang", 8.5, Mm(26.0), Mm(y_pos), &font_bold);
        l.use_text("Qty", 8.5, Mm(115.0), Mm(y_pos), &font_bold);
        l.use_text("Unit", 8.5, Mm(127.0), Mm(y_pos), &font_bold);
        l.use_text("Harga Satuan", 8.5, Mm(142.0), Mm(y_pos), &font_bold);
        l.use_text("Total Harga", 8.5, Mm(169.0), Mm(y_pos), &font_bold);
        draw_hline(l, MARGIN_L, MARGIN_R, y_pos - 2.2, 0.6);
        y_pos - 6.5
    };

    y = draw_table_hdr(&layer, y);

    for item in &detail.items {
        let wrapped = wrap_text(&item.product_name_snapshot, 48);
        let row_h = (wrapped.len() as f32) * 4.2 + 2.0;
        if y - row_h < BOTTOM_LIMIT {
            let (p, l) = doc.add_page(Mm(PAGE_W), Mm(PAGE_H), "Next");
            layer = doc.get_page(p).get_layer(l);
            y = draw_table_hdr(&layer, 278.0);
        }

        layer.use_text(item.line_no.to_string(), 8.5, Mm(17.0), Mm(y), &font_reg);
        for (i, wline) in wrapped.iter().enumerate() {
            layer.use_text(
                wline.clone(),
                8.5,
                Mm(26.0),
                Mm(y - (i as f32) * 4.2),
                &font_reg,
            );
        }
        layer.use_text(format_qty(item.qty), 8.5, Mm(115.0), Mm(y), &font_reg);
        layer.use_text(
            sanitize_ascii(&item.unit_snapshot),
            8.5,
            Mm(127.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            format_idr(item.unit_price_snapshot),
            8.5,
            Mm(142.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            format_idr(item.line_total),
            8.5,
            Mm(169.0),
            Mm(y),
            &font_reg,
        );
        y -= row_h;
        draw_hline(&layer, MARGIN_L, MARGIN_R, y + 1.8, 0.2);
    }

    if y < 95.0 {
        let (p, l) = doc.add_page(Mm(PAGE_W), Mm(PAGE_H), "Summary");
        layer = doc.get_page(p).get_layer(l);
        y = 276.0;
    }

    y -= 4.0;
    if detail.order.tax_amount > 0 {
        layer.use_text("Subtotal", 9.0, Mm(132.0), Mm(y), &font_reg);
        layer.use_text(
            format_idr(detail.order.subtotal_amount),
            9.0,
            Mm(166.0),
            Mm(y),
            &font_reg,
        );
        y -= 4.8;
        layer.use_text(
            format!("PPN ({})", format_bps_percent(detail.order.tax_rate_bps)),
            9.0,
            Mm(132.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            format_idr(detail.order.tax_amount),
            9.0,
            Mm(166.0),
            Mm(y),
            &font_reg,
        );
        y -= 5.2;
    }

    layer.use_text("TOTAL PENAWARAN", 10.0, Mm(126.0), Mm(y), &font_bold);
    layer.use_text(
        format_idr(detail.order.grand_total),
        10.0,
        Mm(166.0),
        Mm(y),
        &font_bold,
    );
    y -= 5.5;

    if detail.order.dp_amount > 0 {
        let dp_label = if detail.order.dp_percent_bps > 0 {
            format!(
                "Ketentuan DP ({})",
                format_bps_percent(detail.order.dp_percent_bps)
            )
        } else {
            "Ketentuan DP".to_string()
        };
        layer.use_text(dp_label, 9.0, Mm(126.0), Mm(y), &font_reg);
        layer.use_text(
            format_idr(detail.order.dp_amount),
            9.0,
            Mm(166.0),
            Mm(y),
            &font_bold,
        );
        y -= 5.5;
    }

    if company.print_show_bank_on_invoice && !banks.is_empty() {
        y -= 4.0;
        let bank_hdr = if company.bank_transfer_label.trim().is_empty() {
            "Pembayaran dapat ditransfer ke rekening di bawah ini:"
        } else {
            company.bank_transfer_label.trim()
        };
        layer.use_text(
            sanitize_ascii(bank_hdr),
            9.0,
            Mm(MARGIN_L),
            Mm(y),
            &font_bold,
        );
        y -= 4.8;
        for bank in banks {
            layer.use_text(
                sanitize_ascii(&format!(
                    "{} - No. Rekening: {} a/n {}",
                    bank.bank_name, bank.account_number, bank.account_holder
                )),
                8.8,
                Mm(MARGIN_L + 2.0),
                Mm(y),
                &font_reg,
            );
            y -= 4.5;
        }
    }

    y -= 5.0;
    let q_closing = if company.quotation_closing.trim().is_empty() {
        format!(
            "Untuk informasi lebih lanjut, hubungi {} ({}). Atas perhatian dan kerjasamanya, kami ucapkan terima kasih.",
            company.phone, company.signatory_name
        )
    } else {
        company.quotation_closing.clone()
    };
    for line in wrap_text(&q_closing, 92) {
        layer.use_text(line, 8.8, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 4.4;
    }
    if !company.quotation_notes.trim().is_empty() {
        y -= 1.5;
        for line in wrap_text(&format!("Catatan: {}", company.quotation_notes.trim()), 92) {
            layer.use_text(line, 8.2, Mm(MARGIN_L), Mm(y), &font_reg);
            y -= 4.0;
        }
    }
    y -= 8.0;
    let greeting = if company.signatory_greeting.trim().is_empty() {
        "Hormat kami,"
    } else {
        company.signatory_greeting.trim()
    };
    layer.use_text(
        sanitize_ascii(greeting),
        9.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_reg,
    );
    y -= 19.0;
    if detail.order.approval_status == "APPROVED" {
        if company.stamp_show {
            draw_company_stamp_pdf(&layer, &font_bold, MARGIN_L + 4.0, y + 9.5, 11.5, company);
        }
        draw_owner_signature(&layer, MARGIN_L + 5.0, y + 1.5, 26.0);
    }
    layer.use_text(
        sanitize_ascii(&company.signatory_name),
        9.5,
        Mm(MARGIN_L),
        Mm(y),
        &font_bold,
    );
    layer.use_text(
        sanitize_ascii(&company.company_name),
        8.5,
        Mm(MARGIN_L),
        Mm(y - 4.2),
        &font_reg,
    );

    save_pdf_bytes(doc)
}

pub fn generate_delivery_order_pdf(
    detail: &OrderDetail,
    company: &CompanySettings,
) -> anyhow::Result<Vec<u8>> {
    let do_no = detail
        .order
        .do_no
        .as_deref()
        .unwrap_or(&detail.order.quotation_no);
    let inv_no = detail.order.invoice_no.as_deref().unwrap_or("-");

    let (doc, page1, layer1) = PdfDocument::new(
        format!("Surat Jalan {do_no}"),
        Mm(PAGE_W),
        Mm(PAGE_H),
        "Layer 1",
    );
    let font_reg = doc.add_builtin_font(BuiltinFont::Helvetica)?;
    let font_bold = doc.add_builtin_font(BuiltinFont::HelveticaBold)?;
    let mut layer = doc.get_page(page1).get_layer(layer1);

    let mut y = draw_header(
        &layer,
        &font_bold,
        &font_reg,
        company,
        "SURAT JALAN / TANDA TERIMA BARANG",
    );

    let do_line = format!("No. Surat Jalan : {}", sanitize_ascii(do_no));
    let do_font = if do_line.len() > 42 {
        7.5
    } else if do_line.len() > 34 {
        8.5
    } else {
        9.5
    };
    layer.use_text(do_line, do_font, Mm(MARGIN_L), Mm(y), &font_bold);
    layer.use_text(
        doc_date_string(
            company,
            detail
                .order
                .delivery_date
                .as_deref()
                .or(detail.order.invoice_date.as_deref()),
        ),
        9.5,
        Mm(132.0),
        Mm(y),
        &font_reg,
    );
    y -= 4.8;
    layer.use_text(
        format!("No. Invoice     : {}", sanitize_ascii(inv_no)),
        9.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_reg,
    );
    y -= 4.8;
    layer.use_text(
        format!(
            "No. PO Customer : {}",
            sanitize_ascii(&detail.order.po_number)
        ),
        9.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_bold,
    );
    y -= 8.0;

    layer.use_text("Kepada Yth :", 9.5, Mm(MARGIN_L), Mm(y), &font_reg);
    y -= 4.8;
    layer.use_text(
        sanitize_ascii(&detail.order.customer_name),
        10.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_bold,
    );
    y -= 4.8;
    if !detail.order.customer_address.trim().is_empty() {
        for line in wrap_text(&detail.order.customer_address, 80) {
            layer.use_text(line, 8.5, Mm(MARGIN_L), Mm(y), &font_reg);
            y -= 4.2;
        }
    }
    let city = if detail.order.customer_city.trim().is_empty() {
        "Tempat".to_string()
    } else {
        sanitize_ascii(&detail.order.customer_city)
    };
    layer.use_text(format!("Di - {city}"), 9.0, Mm(MARGIN_L), Mm(y), &font_reg);
    y -= 8.0;

    let do_intro = if company.delivery_intro.trim().is_empty() {
        format!(
            "Dengan hormat, bersama ini kami kirimkan barang berdasarkan PO nomor {} sebagai berikut:",
            sanitize_ascii(&detail.order.po_number)
        )
    } else {
        company
            .delivery_intro
            .replace("{po_number}", &detail.order.po_number)
    };
    for line in wrap_text(&do_intro, 92) {
        layer.use_text(line, 9.0, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 4.5;
    }
    y -= 2.5;

    let draw_table_hdr = |l: &PdfLayerReference, y_pos: f32| -> f32 {
        draw_hline(l, MARGIN_L, MARGIN_R, y_pos + 3.5, 0.8);
        l.use_text("No", 8.5, Mm(17.0), Mm(y_pos), &font_bold);
        l.use_text("Nama Barang", 8.5, Mm(28.0), Mm(y_pos), &font_bold);
        l.use_text("Quantity", 8.5, Mm(128.0), Mm(y_pos), &font_bold);
        l.use_text("Unit", 8.5, Mm(148.0), Mm(y_pos), &font_bold);
        l.use_text("Keterangan", 8.5, Mm(166.0), Mm(y_pos), &font_bold);
        draw_hline(l, MARGIN_L, MARGIN_R, y_pos - 2.2, 0.6);
        y_pos - 6.5
    };

    y = draw_table_hdr(&layer, y);

    for item in &detail.items {
        let wrapped = wrap_text(&item.product_name_snapshot, 56);
        let row_h = (wrapped.len() as f32) * 4.2 + 2.0;
        if y - row_h < BOTTOM_LIMIT {
            let (p, l) = doc.add_page(Mm(PAGE_W), Mm(PAGE_H), "Next");
            layer = doc.get_page(p).get_layer(l);
            y = draw_table_hdr(&layer, 278.0);
        }
        layer.use_text(item.line_no.to_string(), 8.5, Mm(17.0), Mm(y), &font_reg);
        for (i, wline) in wrapped.iter().enumerate() {
            layer.use_text(
                wline.clone(),
                8.5,
                Mm(28.0),
                Mm(y - (i as f32) * 4.2),
                &font_reg,
            );
        }
        layer.use_text(format_qty(item.qty), 8.5, Mm(128.0), Mm(y), &font_reg);
        layer.use_text(
            sanitize_ascii(&item.unit_snapshot),
            8.5,
            Mm(148.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            sanitize_ascii(&item.item_note),
            8.0,
            Mm(166.0),
            Mm(y),
            &font_reg,
        );
        y -= row_h;
        draw_hline(&layer, MARGIN_L, MARGIN_R, y + 1.8, 0.2);
    }

    if y < 65.0 {
        let (p, l) = doc.add_page(Mm(PAGE_W), Mm(PAGE_H), "Sign");
        layer = doc.get_page(p).get_layer(l);
        y = 270.0;
    }

    y -= 8.0;
    let deliv_note = if company.delivery_notes_default.trim().is_empty() {
        "Mohon untuk diterima dengan baik. Atas perhatian dan kerjasamanya diucapkan terima kasih."
    } else {
        company.delivery_notes_default.trim()
    };
    for line in wrap_text(deliv_note, 92) {
        layer.use_text(line, 8.8, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 4.4;
    }
    y -= 6.0;

    layer.use_text("Pengirim / Supir,", 9.0, Mm(24.0), Mm(y), &font_bold);
    layer.use_text("Penerima Barang,", 9.0, Mm(130.0), Mm(y), &font_bold);
    y -= 20.0;
    if company.stamp_show {
        draw_company_stamp_pdf(&layer, &font_bold, 30.0, y + 9.5, 10.5, company);
    }
    let sender = if detail.order.sender_name.trim().is_empty() {
        "(............................................)".to_string()
    } else {
        sanitize_ascii(&detail.order.sender_name)
    };
    layer.use_text(
        sender,
        9.5,
        Mm(24.0),
        Mm(y),
        if detail.order.sender_name.trim().is_empty() {
            &font_reg
        } else {
            &font_bold
        },
    );
    let receiver = if detail.order.receiver_name.trim().is_empty() {
        "(............................................)".to_string()
    } else {
        sanitize_ascii(&detail.order.receiver_name)
    };
    layer.use_text(
        receiver,
        9.5,
        Mm(130.0),
        Mm(y),
        if detail.order.receiver_name.trim().is_empty() {
            &font_reg
        } else {
            &font_bold
        },
    );

    y -= 12.0;
    let footer_nb = if company.delivery_footer_nb.trim().is_empty() {
        format!(
            "Nb: Mohon tanda terima dokumen ini dapat di-emailkan kembali ke {} setelah berkas diterima.",
            sanitize_ascii(&company.email)
        )
    } else {
        format!("Nb: {}", company.delivery_footer_nb.trim())
    };
    for line in wrap_text(&footer_nb, 100) {
        layer.use_text(line, 8.0, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 4.0;
    }

    save_pdf_bytes(doc)
}

pub fn generate_invoice_pdf(
    detail: &OrderDetail,
    company: &CompanySettings,
    banks: &[BankAccount],
) -> anyhow::Result<Vec<u8>> {
    let inv_no = detail
        .order
        .invoice_no
        .as_deref()
        .unwrap_or(&detail.order.quotation_no);

    let (doc, page1, layer1) = PdfDocument::new(
        format!("Invoice {inv_no}"),
        Mm(PAGE_W),
        Mm(PAGE_H),
        "Layer 1",
    );
    let font_reg = doc.add_builtin_font(BuiltinFont::Helvetica)?;
    let font_bold = doc.add_builtin_font(BuiltinFont::HelveticaBold)?;
    let mut layer = doc.get_page(page1).get_layer(layer1);

    let mut y = draw_header(&layer, &font_bold, &font_reg, company, "INVOICE");

    let inv_line = format!("No. Invoice : {}", sanitize_ascii(inv_no));
    let inv_font = if inv_line.len() > 42 {
        7.5
    } else if inv_line.len() > 34 {
        8.5
    } else {
        9.5
    };
    layer.use_text(inv_line, inv_font, Mm(MARGIN_L), Mm(y), &font_bold);
    layer.use_text(
        doc_date_string(
            company,
            detail
                .order
                .invoice_date
                .as_deref()
                .or(Some(&detail.order.order_date)),
        ),
        9.5,
        Mm(132.0),
        Mm(y),
        &font_reg,
    );
    y -= 5.0;
    if let Some(dno) = detail
        .order
        .do_no
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let sj_line = format!("No. SJ      : {}", sanitize_ascii(dno));
        let sj_font = if sj_line.len() > 54 { 8.0 } else { 9.0 };
        layer.use_text(sj_line, sj_font, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 5.0;
    }
    if !detail.order.po_number.trim().is_empty() {
        layer.use_text(
            format!("No. PO      : {}", sanitize_ascii(&detail.order.po_number)),
            9.0,
            Mm(MARGIN_L),
            Mm(y),
            &font_reg,
        );
        y -= 5.0;
    }
    let due_id = selvy_domain::format_ddmmyyyy(&detail.order.due_date_str());
    layer.use_text(
        format!(
            "Jatuh Tempo : {} ({})",
            sanitize_ascii(&due_id),
            sanitize_ascii(&detail.order.terms_label())
        ),
        9.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_reg,
    );
    y -= 9.0;

    layer.use_text("Kepada Yth :", 9.5, Mm(MARGIN_L), Mm(y), &font_reg);
    y -= 4.8;
    layer.use_text(
        sanitize_ascii(&detail.order.customer_name),
        10.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_bold,
    );
    y -= 4.8;
    let city = if detail.order.customer_city.trim().is_empty() {
        "Tempat".to_string()
    } else {
        sanitize_ascii(&detail.order.customer_city)
    };
    layer.use_text(format!("Di - {city}"), 9.5, Mm(MARGIN_L), Mm(y), &font_reg);
    y -= 7.5;

    let inv_intro = if company.invoice_intro.trim().is_empty() {
        format!(
            "Dengan hormat, bersama ini kami kirimkan tagihan berdasarkan PO dengan nomor: {}. Berikut data terlampir:",
            sanitize_ascii(&detail.order.po_number)
        )
    } else {
        company
            .invoice_intro
            .replace("{po_number}", &detail.order.po_number)
    };
    for line in wrap_text(&inv_intro, 92) {
        layer.use_text(line, 9.0, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 4.5;
    }
    y -= 2.5;

    let draw_table_hdr = |l: &PdfLayerReference, y_pos: f32| -> f32 {
        draw_hline(l, MARGIN_L, MARGIN_R, y_pos + 3.5, 0.8);
        l.use_text("No", 8.5, Mm(17.0), Mm(y_pos), &font_bold);
        l.use_text("Nama Barang", 8.5, Mm(26.0), Mm(y_pos), &font_bold);
        l.use_text("Qty", 8.5, Mm(115.0), Mm(y_pos), &font_bold);
        l.use_text("Unit", 8.5, Mm(127.0), Mm(y_pos), &font_bold);
        l.use_text("Harga", 8.5, Mm(142.0), Mm(y_pos), &font_bold);
        l.use_text("Total Harga", 8.5, Mm(169.0), Mm(y_pos), &font_bold);
        draw_hline(l, MARGIN_L, MARGIN_R, y_pos - 2.2, 0.6);
        y_pos - 6.5
    };

    y = draw_table_hdr(&layer, y);

    for item in &detail.items {
        let wrapped = wrap_text(&item.product_name_snapshot, 48);
        let row_h = (wrapped.len() as f32) * 4.2 + 2.0;
        if y - row_h < BOTTOM_LIMIT {
            let (p, l) = doc.add_page(Mm(PAGE_W), Mm(PAGE_H), "Next");
            layer = doc.get_page(p).get_layer(l);
            y = draw_table_hdr(&layer, 278.0);
        }
        layer.use_text(item.line_no.to_string(), 8.5, Mm(17.0), Mm(y), &font_reg);
        for (i, wline) in wrapped.iter().enumerate() {
            layer.use_text(
                wline.clone(),
                8.5,
                Mm(26.0),
                Mm(y - (i as f32) * 4.2),
                &font_reg,
            );
        }
        layer.use_text(format_qty(item.qty), 8.5, Mm(115.0), Mm(y), &font_reg);
        layer.use_text(
            sanitize_ascii(&item.unit_snapshot),
            8.5,
            Mm(127.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            format_idr(item.unit_price_snapshot),
            8.5,
            Mm(142.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            format_idr(item.line_total),
            8.5,
            Mm(169.0),
            Mm(y),
            &font_reg,
        );
        y -= row_h;
        draw_hline(&layer, MARGIN_L, MARGIN_R, y + 1.8, 0.2);
    }

    if y < 95.0 {
        let (p, l) = doc.add_page(Mm(PAGE_W), Mm(PAGE_H), "Summary");
        layer = doc.get_page(p).get_layer(l);
        y = 274.0;
    }

    y -= 4.0;
    if detail.order.tax_amount > 0 {
        layer.use_text("Subtotal", 9.0, Mm(130.0), Mm(y), &font_reg);
        layer.use_text(
            format_idr(detail.order.subtotal_amount),
            9.0,
            Mm(166.0),
            Mm(y),
            &font_reg,
        );
        y -= 4.8;
        layer.use_text(
            format!("PPN ({})", format_bps_percent(detail.order.tax_rate_bps)),
            9.0,
            Mm(130.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            format_idr(detail.order.tax_amount),
            9.0,
            Mm(166.0),
            Mm(y),
            &font_reg,
        );
        y -= 5.2;
    }

    layer.use_text("TOTAL TAGIHAN", 10.0, Mm(126.0), Mm(y), &font_bold);
    layer.use_text(
        format_idr(detail.order.grand_total),
        10.0,
        Mm(166.0),
        Mm(y),
        &font_bold,
    );
    y -= 5.5;

    if detail.order.dp_amount > 0 {
        layer.use_text(
            format!("DP ({})", format_bps_percent(detail.order.dp_percent_bps)),
            9.0,
            Mm(126.0),
            Mm(y),
            &font_reg,
        );
        layer.use_text(
            format_idr(detail.order.dp_amount),
            9.0,
            Mm(166.0),
            Mm(y),
            &font_reg,
        );
        y -= 4.8;
    }
    if detail.order.paid_amount > 0 {
        layer.use_text("Sudah Dibayar", 9.0, Mm(126.0), Mm(y), &font_reg);
        layer.use_text(
            format_idr(detail.order.paid_amount),
            9.0,
            Mm(166.0),
            Mm(y),
            &font_reg,
        );
        y -= 4.8;
        layer.use_text("SISA TAGIHAN", 9.5, Mm(126.0), Mm(y), &font_bold);
        layer.use_text(
            format_idr(detail.order.remaining_amount),
            9.5,
            Mm(166.0),
            Mm(y),
            &font_bold,
        );
        y -= 5.5;
    }

    if company.print_show_bank_on_invoice && !banks.is_empty() {
        y -= 6.0;
        let bank_hdr = if company.bank_transfer_label.trim().is_empty() {
            "Pembayaran dapat ditransfer ke rekening di bawah ini:"
        } else {
            company.bank_transfer_label.trim()
        };
        layer.use_text(
            sanitize_ascii(bank_hdr),
            9.0,
            Mm(MARGIN_L),
            Mm(y),
            &font_bold,
        );
        y -= 5.2;
        for bank in banks {
            layer.use_text(
                sanitize_ascii(&format!(
                    "{} - No. Rekening: {} a/n {}",
                    bank.bank_name, bank.account_number, bank.account_holder
                )),
                9.0,
                Mm(MARGIN_L + 2.0),
                Mm(y),
                &font_reg,
            );
            y -= 4.8;
        }
    }

    y -= 5.0;
    let inv_closing = if company.invoice_closing.trim().is_empty() {
        "Demikian atas perhatian dan kerjasama yang baik selama ini, kami ucapkan terima kasih."
    } else {
        company.invoice_closing.trim()
    };
    for line in wrap_text(inv_closing, 92) {
        layer.use_text(line, 8.8, Mm(MARGIN_L), Mm(y), &font_reg);
        y -= 4.4;
    }
    if !company.invoice_notes.trim().is_empty() {
        y -= 1.5;
        for line in wrap_text(&format!("Catatan: {}", company.invoice_notes.trim()), 92) {
            layer.use_text(line, 8.2, Mm(MARGIN_L), Mm(y), &font_reg);
            y -= 4.0;
        }
    }
    y -= 8.0;
    let greeting = if company.signatory_greeting.trim().is_empty() {
        "Hormat kami,"
    } else {
        company.signatory_greeting.trim()
    };
    layer.use_text(
        sanitize_ascii(greeting),
        9.0,
        Mm(MARGIN_L),
        Mm(y),
        &font_reg,
    );
    y -= 19.0;
    if company.stamp_show {
        draw_company_stamp_pdf(&layer, &font_bold, MARGIN_L + 4.0, y + 9.5, 11.5, company);
    }
    draw_owner_signature(&layer, MARGIN_L + 5.0, y + 1.5, 26.0);
    layer.use_text(
        sanitize_ascii(&company.signatory_name),
        9.5,
        Mm(MARGIN_L),
        Mm(y),
        &font_bold,
    );
    layer.use_text(
        sanitize_ascii(&company.company_name),
        8.5,
        Mm(MARGIN_L),
        Mm(y - 4.2),
        &font_reg,
    );

    save_pdf_bytes(doc)
}

fn save_pdf_bytes(doc: printpdf::PdfDocumentReference) -> anyhow::Result<Vec<u8>> {
    let mut buf = Vec::new();
    {
        let mut writer = BufWriter::new(&mut buf);
        doc.save(&mut writer).context("Gagal menulis byte PDF")?;
    }
    Ok(buf)
}
