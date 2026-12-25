use serde::{Deserialize, Serialize};
use std::fmt;

use crate::DomainError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UserRole {
    Owner,
    Sales,
    Finance,
    Warehouse,
}

impl UserRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Owner => "OWNER",
            Self::Sales => "SALES",
            Self::Finance => "FINANCE",
            Self::Warehouse => "WAREHOUSE",
        }
    }

    pub fn parse(s: &str) -> Result<Self, DomainError> {
        match s.trim().to_uppercase().as_str() {
            "OWNER" | "ADMIN" => Ok(Self::Owner),
            "SALES" => Ok(Self::Sales),
            "FINANCE" => Ok(Self::Finance),
            "WAREHOUSE" => Ok(Self::Warehouse),
            other => Err(DomainError::Validation(format!(
                "Role tidak dikenal: {other}"
            ))),
        }
    }

    pub fn can_view_cost_and_profit(&self) -> bool {
        matches!(self, Self::Owner | Self::Finance)
    }

    pub fn can_manage_settings(&self) -> bool {
        matches!(self, Self::Owner)
    }

    pub fn can_record_payment(&self) -> bool {
        matches!(self, Self::Owner | Self::Finance)
    }

    pub fn can_manage_orders(&self) -> bool {
        matches!(self, Self::Owner | Self::Sales)
    }

    pub fn can_manage_delivery(&self) -> bool {
        matches!(self, Self::Owner | Self::Sales | Self::Warehouse)
    }
}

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
