use serde::{Deserialize, Serialize};
use std::fmt;

use crate::DomainError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UserRole {
    Owner,
    Manager,
    Sales,
    Finance,
    Warehouse,
    Viewer,
}

impl UserRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Owner => "OWNER",
            Self::Manager => "MANAGER",
            Self::Sales => "SALES",
            Self::Finance => "FINANCE",
            Self::Warehouse => "WAREHOUSE",
            Self::Viewer => "VIEWER",
        }
    }

    /// Maps extended/custom roles to one of the 4 legacy SQL CHECK constraint values.
    pub fn legacy_column_str(&self) -> &'static str {
        match self {
            Self::Owner => "OWNER",
            Self::Finance => "FINANCE",
            Self::Warehouse => "WAREHOUSE",
            Self::Manager | Self::Sales | Self::Viewer => "SALES",
        }
    }

    pub fn parse(s: &str) -> Result<Self, DomainError> {
        match s.trim().to_uppercase().as_str() {
            "OWNER" | "ADMIN" => Ok(Self::Owner),
            "MANAGER" => Ok(Self::Manager),
            "SALES" => Ok(Self::Sales),
            "FINANCE" => Ok(Self::Finance),
            "WAREHOUSE" => Ok(Self::Warehouse),
            "VIEWER" | "AUDITOR" => Ok(Self::Viewer),
            other => Err(DomainError::Validation(format!(
                "Role tidak dikenal: {other}"
            ))),
        }
    }

    pub fn default_permissions(&self) -> Vec<String> {
        let perms: &[&str] = match self {
            Self::Owner => &[
                "dashboard.view",
                "orders.view",
                "orders.create",
                "orders.approve_po",
                "delivery.manage",
                "payments.record",
                "customers.manage",
                "pricing.manage",
                "products.manage",
                "profit.view",
                "reports.view",
                "reports.export",
                "settings.manage",
                "users.manage",
            ],
            Self::Manager => &[
                "dashboard.view",
                "orders.view",
                "orders.create",
                "orders.approve_po",
                "delivery.manage",
                "payments.record",
                "customers.manage",
                "pricing.manage",
                "products.manage",
                "profit.view",
                "reports.view",
                "reports.export",
            ],
            Self::Sales => &[
                "dashboard.view",
                "orders.view",
                "orders.create",
                "orders.approve_po",
                "customers.manage",
                "pricing.manage",
                "products.manage",
                "reports.view",
            ],
            Self::Finance => &[
                "dashboard.view",
                "orders.view",
                "payments.record",
                "profit.view",
                "reports.view",
                "reports.export",
            ],
            Self::Warehouse => &["dashboard.view", "orders.view", "delivery.manage"],
            Self::Viewer => &["dashboard.view", "orders.view", "reports.view"],
        };
        perms.iter().map(|s| (*s).to_string()).collect()
    }

    pub fn can_view_cost_and_profit(&self) -> bool {
        matches!(self, Self::Owner | Self::Manager | Self::Finance)
    }

    pub fn can_manage_settings(&self) -> bool {
        matches!(self, Self::Owner)
    }

    pub fn can_record_payment(&self) -> bool {
        matches!(self, Self::Owner | Self::Manager | Self::Finance)
    }

    pub fn can_manage_orders(&self) -> bool {
        matches!(self, Self::Owner | Self::Manager | Self::Sales)
    }

    pub fn can_manage_delivery(&self) -> bool {
        matches!(
            self,
            Self::Owner | Self::Manager | Self::Sales | Self::Warehouse
        )
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct PermissionMeta {
    pub code: &'static str,
    pub label: &'static str,
    pub group: &'static str,
}

pub const ALL_PERMISSIONS: &[PermissionMeta] = &[
    PermissionMeta {
        code: "dashboard.view",
        label: "Lihat Dashboard & Ringkasan KPI",
        group: "Dashboard",
    },
    PermissionMeta {
        code: "orders.view",
        label: "Lihat Daftar Order & Cetak A4/PDF",
        group: "Penjualan & Order",
    },
    PermissionMeta {
        code: "orders.create",
        label: "Buat Penawaran Baru (SO)",
        group: "Penjualan & Order",
    },
    PermissionMeta {
        code: "orders.approve_po",
        label: "Kirim Penawaran, Terima PO, Atur PPN/DP & Batal",
        group: "Penjualan & Order",
    },
    PermissionMeta {
        code: "delivery.manage",
        label: "Kelola Pengiriman & Surat Jalan (DO)",
        group: "Gudang & Logistik",
    },
    PermissionMeta {
        code: "payments.record",
        label: "Catat Pembayaran (DP / Termin / Pelunasan)",
        group: "Keuangan",
    },
    PermissionMeta {
        code: "profit.view",
        label: "Lihat Harga Beli (HPP), Profit & Margin",
        group: "Keuangan",
    },
    PermissionMeta {
        code: "customers.manage",
        label: "Tambah & Edit Master Customer",
        group: "Master Data",
    },
    PermissionMeta {
        code: "pricing.manage",
        label: "Atur Harga Khusus per Customer",
        group: "Master Data",
    },
    PermissionMeta {
        code: "products.manage",
        label: "Tambah & Edit Master Barang & Satuan",
        group: "Master Data",
    },
    PermissionMeta {
        code: "reports.view",
        label: "Lihat Laporan Penjualan & Piutang",
        group: "Laporan",
    },
    PermissionMeta {
        code: "reports.export",
        label: "Export Laporan ke Excel (.xlsx)",
        group: "Laporan",
    },
    PermissionMeta {
        code: "settings.manage",
        label: "Kelola Pengaturan Bisnis, Tema, Cetak & Backup",
        group: "Administrasi",
    },
    PermissionMeta {
        code: "users.manage",
        label: "Kelola User, Role & Matriks Hak Akses",
        group: "Administrasi",
    },
];

impl fmt::Display for UserRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderStatus {
    Draft,
    QuotationSent,
    PoReceived,
    Delivering,
    Delivered,
    Paid,
    Cancelled,
}

impl OrderStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::QuotationSent => "QUOTATION_SENT",
            Self::PoReceived => "PO_RECEIVED",
            Self::Delivering => "DELIVERING",
            Self::Delivered => "DELIVERED",
            Self::Paid => "PAID",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub fn label_id(&self) -> &'static str {
        match self {
            Self::Draft => "Draft Prospek",
            Self::QuotationSent => "Penawaran Terkirim",
            Self::PoReceived => "PO Diterima",
            Self::Delivering => "Dalam Pengiriman",
            Self::Delivered => "Barang Diterima",
            Self::Paid => "Selesai / Lunas",
            Self::Cancelled => "Dibatalkan",
        }
    }

    pub fn parse(s: &str) -> Result<Self, DomainError> {
        match s.trim().to_uppercase().as_str() {
            "DRAFT" => Ok(Self::Draft),
            "QUOTATION_SENT" => Ok(Self::QuotationSent),
            "PO_RECEIVED" => Ok(Self::PoReceived),
            "DELIVERING" => Ok(Self::Delivering),
            "DELIVERED" => Ok(Self::Delivered),
            "PAID" => Ok(Self::Paid),
            "CANCELLED" => Ok(Self::Cancelled),
            other => Err(DomainError::Validation(format!(
                "Status order tidak valid: {other}"
            ))),
        }
    }

    /// Strict order lifecycle state machine transitions.
    pub fn can_transition_to(&self, next: Self) -> bool {
        use OrderStatus::*;
        matches!(
            (self, next),
            (Draft, QuotationSent)
                | (Draft, PoReceived)
                | (Draft, Cancelled)
                | (QuotationSent, PoReceived)
                | (QuotationSent, Cancelled)
                | (PoReceived, Delivering)
                | (PoReceived, Delivered)
                | (PoReceived, Paid)
                | (PoReceived, Cancelled)
                | (Delivering, Delivered)
                | (Delivering, Paid)
                | (Delivered, Paid)
        )
    }

    pub fn validate_transition(&self, next: Self) -> Result<(), DomainError> {
        if *self == next || self.can_transition_to(next) {
            Ok(())
        } else {
            Err(DomainError::InvalidStatusTransition {
                from: self.as_str().to_string(),
                to: next.as_str().to_string(),
            })
        }
    }

    pub fn has_po(&self) -> bool {
        matches!(
            self,
            Self::PoReceived | Self::Delivering | Self::Delivered | Self::Paid
        )
    }
}

impl fmt::Display for OrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentStatus {
    Unpaid,
    Partial,
    Paid,
}

impl PaymentStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unpaid => "UNPAID",
            Self::Partial => "PARTIAL",
            Self::Paid => "PAID",
        }
    }

    pub fn label_id(&self) -> &'static str {
        match self {
            Self::Unpaid => "BELUM BAYAR",
            Self::Partial => "DP / SEBAGIAN",
            Self::Paid => "TERBAYAR",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_uppercase().as_str() {
            "PAID" | "TERBAYAR" => Self::Paid,
            "PARTIAL" | "DP" => Self::Partial,
            _ => Self::Unpaid,
        }
    }

    pub fn from_amounts(grand_total: i64, paid_amount: i64) -> Self {
        if paid_amount <= 0 {
            Self::Unpaid
        } else if paid_amount >= grand_total && grand_total > 0 {
            Self::Paid
        } else {
            Self::Partial
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentType {
    Dp,
    Termin,
    Pelunasan,
    Full,
}

impl PaymentType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dp => "DP",
            Self::Termin => "TERMIN",
            Self::Pelunasan => "PELUNASAN",
            Self::Full => "FULL",
        }
    }

    pub fn parse(s: &str) -> Result<Self, DomainError> {
        match s.trim().to_uppercase().as_str() {
            "DP" => Ok(Self::Dp),
            "TERMIN" => Ok(Self::Termin),
            "PELUNASAN" => Ok(Self::Pelunasan),
            "FULL" => Ok(Self::Full),
            other => Err(DomainError::Validation(format!(
                "Tipe pembayaran tidak valid: {other}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_order_state_machine() {
        assert!(OrderStatus::Draft.can_transition_to(OrderStatus::QuotationSent));
        assert!(OrderStatus::QuotationSent.can_transition_to(OrderStatus::PoReceived));
        assert!(OrderStatus::PoReceived.can_transition_to(OrderStatus::Paid));
        assert!(!OrderStatus::Paid.can_transition_to(OrderStatus::Draft));
        assert!(!OrderStatus::Cancelled.can_transition_to(OrderStatus::PoReceived));
    }

    #[test]
    fn test_payment_status_derivation() {
        assert_eq!(
            PaymentStatus::from_amounts(10_000_000, 0),
            PaymentStatus::Unpaid
        );
        assert_eq!(
            PaymentStatus::from_amounts(10_000_000, 3_000_000),
            PaymentStatus::Partial
        );
        assert_eq!(
            PaymentStatus::from_amounts(10_000_000, 10_000_000),
            PaymentStatus::Paid
        );
    }
}
