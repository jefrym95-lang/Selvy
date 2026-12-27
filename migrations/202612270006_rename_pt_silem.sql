-- Migration 0006: Rename business entity to PT. SILEM DELAPAN JAYA

UPDATE company_settings
SET company_name = 'PT. SILEM DELAPAN JAYA',
    updated_at = datetime('now')
WHERE company_name IN ('CV. KRISNA KARYA MANDIRI', 'CV. Krisna Karya Mandiri');
