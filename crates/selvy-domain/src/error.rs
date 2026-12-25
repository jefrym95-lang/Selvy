use thiserror::Error;

#[derive(Debug, Error)]
pub enum DomainError {
    #[error("Transisi status tidak valid dari {from} ke {to}")]
    InvalidStatusTransition { from: String, to: String },

    #[error("Validasi gagal: {0}")]
    Validation(String),

    #[error("Data tidak ditemukan: {0}")]
    NotFound(String),

    #[error("Akses ditolak: {0}")]
    Forbidden(String),

    #[error("Konflik data: {0}")]
    Conflict(String),
}
