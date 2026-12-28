#!/usr/bin/env python3
"""
Studio Generator Video Tutorial Interaktif — PT. SILEM DELAPAN JAYA
Menggunakan:
- Live app (selvy-server) dengan data realistis
- Playwright + Google Chrome (1280x720)
- Animasi Kursor Mouse kustom (smooth glide, target spotlight ring, click ripple)
- Narasi suara Bahasa Indonesia Neural (edge-tts id-ID-ArdiNeural)
- Subtitle sinkron (.vtt) + ffmpeg H.264/AAC encoding (faststart untuk streaming HP & Desktop)
"""
import asyncio
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
import urllib.parse
import urllib.request
import http.cookiejar
from pathlib import Path
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "assets" / "tutorials"
OUT_DIR.mkdir(parents=True, exist_ok=True)
SERVER_BIN = ROOT / "target" / "x86_64-unknown-linux-musl" / "release" / "selvy-server"
VOICE = "id-ID-ArdiNeural"

CURSOR_INIT_JS = r"""
(() => {
  if (typeof window.__tutSetCaption === 'function') return;

  const CSS_TEXT = `
    #tut-cursor {
      position: fixed; left: 640px; top: 360px; z-index: 999999;
      pointer-events: none; width: 32px; height: 32px;
      transform: translate(-4px, -3px);
      transition: left 0.55s cubic-bezier(0.22, 1, 0.36, 1), top 0.55s cubic-bezier(0.22, 1, 0.36, 1), transform 0.12s ease;
      filter: drop-shadow(0 4px 8px rgba(15, 23, 42, 0.45));
    }
    #tut-cursor.clicking { transform: translate(-4px, -3px) scale(0.84); }
    .tut-ripple {
      position: fixed; z-index: 999998; pointer-events: none;
      width: 22px; height: 22px; border-radius: 999px;
      border: 3px solid #f59e0b; background: rgba(245, 158, 11, 0.28);
      transform: translate(-50%, -50%) scale(0.4); opacity: 1;
      animation: tutRippleAnim 0.65s ease-out forwards;
    }
    @keyframes tutRippleAnim {
      0% { transform: translate(-50%, -50%) scale(0.4); opacity: 1; }
      100% { transform: translate(-50%, -50%) scale(2.8); opacity: 0; }
    }
    #tut-spotlight {
      position: fixed; z-index: 999997; pointer-events: none;
      border: 3px solid #f59e0b; border-radius: 10px;
      box-shadow: 0 0 0 5px rgba(245, 158, 11, 0.22);
      transition: all 0.35s cubic-bezier(0.22, 1, 0.36, 1);
      display: none;
    }
    #tut-banner {
      position: fixed; left: 50%; bottom: 18px; transform: translateX(-50%);
      z-index: 999996; pointer-events: none;
      max-width: 92%; min-width: 420px;
      background: rgba(15, 23, 42, 0.92); color: #f8fafc;
      border: 1px solid rgba(255, 255, 255, 0.18);
      border-left: 5px solid #f59e0b;
      border-radius: 12px; padding: 12px 18px;
      box-shadow: 0 14px 36px rgba(15, 23, 42, 0.38);
      font-family: "Inter", system-ui, sans-serif;
      display: flex; align-items: center; gap: 12px;
      backdrop-filter: blur(8px);
    }
    #tut-step-pill {
      background: #f59e0b; color: #0f172a; font-weight: 800; font-size: 12px;
      padding: 4px 10px; border-radius: 999px; white-space: nowrap; flex-shrink: 0;
    }
    #tut-caption-text { font-size: 14.5px; font-weight: 600; line-height: 1.35; }
  `;

  function ensureNodes() {
    if (!document.body) return;
    if (!document.getElementById('tut-style')) {
      const style = document.createElement('style');
      style.id = 'tut-style';
      style.textContent = CSS_TEXT;
      (document.head || document.body).appendChild(style);
    }
    if (!document.getElementById('tut-spotlight')) {
      const sp = document.createElement('div');
      sp.id = 'tut-spotlight';
      document.body.appendChild(sp);
    }
    if (!document.getElementById('tut-banner')) {
      const b = document.createElement('div');
      b.id = 'tut-banner';
      const savedPill = sessionStorage.getItem('__tutPill') || 'PANDUAN';
      const savedCap = sessionStorage.getItem('__tutCap') || 'PT. SILEM DELAPAN JAYA';
      b.innerHTML = '<span id="tut-step-pill"></span><span id="tut-caption-text"></span>';
      b.querySelector('#tut-step-pill').textContent = savedPill;
      b.querySelector('#tut-caption-text').textContent = savedCap;
      document.body.appendChild(b);
    }
    if (!document.getElementById('tut-cursor')) {
      const c = document.createElement('div');
      c.id = 'tut-cursor';
      c.innerHTML = `<svg viewBox="0 0 32 32" width="32" height="32" xmlns="http://www.w3.org/2000/svg">
        <path d="M4 3 L4 26 L10.5 20 L15.5 29 L19 27.2 L14 18.2 L23 18.2 Z" fill="#ffffff" stroke="#0f172a" stroke-width="2.2" stroke-linejoin="round"/>
      </svg>`;
      document.body.appendChild(c);
    }
  }
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', ensureNodes);
  } else {
    ensureNodes();
  }
  window.__tutEnsure = ensureNodes;
  window.__tutSetCaption = (step, text) => {
    try { sessionStorage.setItem('__tutPill', step); sessionStorage.setItem('__tutCap', text); } catch(e) {}
    ensureNodes();
    const p = document.getElementById('tut-step-pill');
    const t = document.getElementById('tut-caption-text');
    if (p) p.textContent = step;
    if (t) t.textContent = text;
  };
  window.__tutMove = (x, y) => {
    ensureNodes();
    const c = document.getElementById('tut-cursor');
    if (c) { c.style.left = x + 'px'; c.style.top = y + 'px'; }
  };
  window.__tutHighlight = (rect) => {
    ensureNodes();
    const sp = document.getElementById('tut-spotlight');
    if (!sp) return;
    if (!rect) { sp.style.display = 'none'; return; }
    sp.style.display = 'block';
    sp.style.left = (rect.x - 4) + 'px';
    sp.style.top = (rect.y - 4) + 'px';
    sp.style.width = (rect.width + 8) + 'px';
    sp.style.height = (rect.height + 8) + 'px';
  };
  window.__tutRipple = (x, y) => {
    ensureNodes();
    const c = document.getElementById('tut-cursor');
    if (c) {
      c.classList.add('clicking');
      setTimeout(() => c.classList.remove('clicking'), 180);
    }
    const r = document.createElement('div');
    r.className = 'tut-ripple';
    r.style.left = x + 'px';
    r.style.top = y + 'px';
    document.body.appendChild(r);
    setTimeout(() => r.remove(), 700);
  };
})();
"""


def synth_tts(text: str, out_mp3: Path) -> float:
    last_err = None
    for attempt in range(4):
        try:
            subprocess.run(
                ["edge-tts", "--voice", VOICE, "--rate=+6%", "--text", text, "--write-media", str(out_mp3)],
                check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30,
            )
            break
        except Exception as e:
            last_err = e
            time.sleep(1.5 * (attempt + 1))
    else:
        raise last_err
    probe = subprocess.check_output([
        "ffprobe", "-v", "error", "-show_entries", "format=duration",
        "-of", "default=noprint_wrappers=1:nokey=1", str(out_mp3)
    ]).decode().strip()
    return float(probe)


def fmt_vtt_ts(sec: float) -> str:
    ms = int(round(sec * 1000))
    h = ms // 3600000
    m = (ms % 3600000) // 60000
    s = (ms % 60000) // 1000
    rem = ms % 1000
    return f"{h:02d}:{m:02d}:{s:02d}.{rem:03d}"


class TutorialDirector:
    def __init__(self, page, work_dir: Path):
        self.page = page
        self.work_dir = work_dir
        self.t0 = time.monotonic()
        self.cues = []  # (start_sec, end_sec, audio_path, caption_text)
        self.step_idx = 0

    def now(self) -> float:
        return time.monotonic() - self.t0

    def ensure_overlay(self):
        self.page.evaluate(CURSOR_INIT_JS)

    def move_to_locator(self, loc, click: bool = False):
        self.ensure_overlay()
        loc.scroll_into_view_if_needed()
        box = loc.bounding_box()
        if not box:
            return
        cx = box["x"] + box["width"] / 2.0
        cy = box["y"] + box["height"] / 2.0
        self.page.evaluate("([r, x, y]) => { window.__tutHighlight(r); window.__tutMove(x, y); }", [box, cx, cy])
        self.page.wait_for_timeout(650)
        if click:
            self.page.evaluate("([x, y]) => window.__tutRipple(x, y)", [cx, cy])
            self.page.wait_for_timeout(280)
            loc.click()
            self.page.wait_for_timeout(350)

    def narrate_step(self, pill: str, caption: str, spoken: str, action_fn=None, extra_pause: float = 0.5):
        self.step_idx += 1
        mp3 = self.work_dir / f"step_{self.step_idx:02d}.mp3"
        dur = synth_tts(spoken, mp3)
        self.ensure_overlay()
        self.page.evaluate("([p, c]) => window.__tutSetCaption(p, c)", [pill, caption])
        start = self.now()
        if action_fn is not None:
            action_fn()
        elapsed = self.now() - start
        remain = max(0.25, dur - elapsed + extra_pause)
        self.page.wait_for_timeout(int(remain * 1000))
        end = self.now()
        self.cues.append((start, min(end, start + dur + 0.15), mp3, caption))


def compose_final_video(raw_webm: Path, cues: list, out_mp4: Path, out_vtt: Path):
    # Write VTT subtitles
    vtt_lines = ["WEBVTT", ""]
    for idx, (s, e, _, txt) in enumerate(cues, 1):
        vtt_lines.append(f"{idx}")
        vtt_lines.append(f"{fmt_vtt_ts(s)} --> {fmt_vtt_ts(e)}")
        vtt_lines.append(txt)
        vtt_lines.append("")
    out_vtt.write_text("\n".join(vtt_lines), encoding="utf-8")

    # Mix all narration clips at their exact start timestamps using ffmpeg adelay + amix
    cmd = ["ffmpeg", "-y", "-i", str(raw_webm)]
    for _, _, mp3, _ in cues:
        cmd += ["-i", str(mp3)]

    filter_parts = []
    mix_inputs = []
    for i, (s, _, _, _) in enumerate(cues):
        delay_ms = max(0, int(round(s * 1000)))
        filter_parts.append(f"[{i+1}:a]adelay={delay_ms}|{delay_ms},volume=1.35[a{i}]")
        mix_inputs.append(f"[a{i}]")

    filter_parts.append(
        "".join(mix_inputs) + f"amix=inputs={len(cues)}:duration=longest:normalize=0,alimiter=limit=0.95[aout]"
    )
    filter_complex = ";".join(filter_parts)

    cmd += [
        "-filter_complex", filter_complex,
        "-map", "0:v:0",
        "-map", "[aout]",
        "-c:v", "libx264", "-preset", "medium", "-crf", "26",
        "-pix_fmt", "yuv420p",
        "-r", "24",
        "-c:a", "aac", "-b:a", "96k", "-ar", "44100",
        "-movflags", "+faststart",
        "-shortest",
        str(out_mp4),
    ]
    subprocess.run(cmd, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def seed_demo_server(port: int, tmp_dir: Path):
    db_path = tmp_dir / "tut.db"
    bkp_dir = tmp_dir / "bkp"
    bkp_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["DATABASE_URL"] = f"sqlite://{db_path}?mode=rwc"
    env["SELVY_BIND"] = f"127.0.0.1:{port}"
    env["SELVY_ADMIN_USER"] = "admin"
    env["SELVY_ADMIN_PASSWORD"] = "SilemDemo2026!"
    env["SELVY_BACKUP_DIR"] = str(bkp_dir)
    env["SELVY_PUBLIC_BASE_URL"] = "https://app.ptsilemdelapanjaya.com"

    proc = subprocess.Popen([str(SERVER_BIN)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    for _ in range(40):
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health/live", timeout=1) as r:
                if r.status == 200:
                    break
        except Exception:
            time.sleep(0.5)
    else:
        raise RuntimeError("Server failed to start")

    # Seed realistic PT. SILEM DELAPAN JAYA data via authenticated HTTP requests
    cj = http.cookiejar.CookieJar()
    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj))
    opener.open(f"http://127.0.0.1:{port}/login").read()
    csrf = next(c.value for c in cj if c.name == "app_csrf")
    opener.open(f"http://127.0.0.1:{port}/login", data=urllib.parse.urlencode({
        "username": "admin", "password": "SilemDemo2026!", "csrf_token": csrf
    }).encode()).read()
    csrf = next((c.value for c in cj if c.name == "app_csrf"), csrf)

    # Seed products
    products = [
        ("PRD-001", "Oli Hidrolik ISO VG 68 (Drum 209L)", "DRUM", "6200000", "5100000"),
        ("PRD-002", "Filter Oli Heavy Duty Caterpillar", "PCS", "385000", "275000"),
        ("PRD-003", "Grease Lithium EP-2 (Pail 16Kg)", "PAIL", "950000", "760000"),
        ("PRD-004", "Selang Hidrolik R2 1 Inch (Meter)", "MTR", "195000", "135000"),
    ]
    for sku, name, unit, sell, buy in products:
        opener.open(f"http://127.0.0.1:{port}/products", data=urllib.parse.urlencode({
            "csrf_token": csrf, "sku": sku, "name": name, "unit_code": unit,
            "sell_price": sell, "buy_price": buy
        }).encode()).read()

    # Seed customers
    customers = [
        ("CUST-01", "PT Borneo Tambang Utama", "Samarinda", "0541-778899", "Jl. Slamet Riyadi No. 18", "Bapak Hendra", "081255001122", "081344009988"),
        ("CUST-02", "CV Mahakam Energi Mandiri", "Balikpapan", "0542-881122", "Jl. Jenderal Sudirman Kav. 45", "Ibu Rina", "081154007788", "082155667788"),
        ("CUST-03", "PT Kaltim Konstruksi Jaya", "Bontang", "0548-221100", "Jl. Pupuk Raya Blok C-3", "Bapak Dedi", "085247003344", ""),
    ]
    for code, name, city, phone, addr, pic, pic_p, alt_p in customers:
        opener.open(f"http://127.0.0.1:{port}/customers", data=urllib.parse.urlencode({
            "csrf_token": csrf, "code": code, "name": name, "city": city, "phone": phone,
            "address": addr, "pic_name": pic, "pic_phone": pic_p, "alt_phone": alt_p
        }).encode()).read()

    # Create one historical completed order + one unpaid PO for Smart AI & Bulk WA demo
    new_ord_html = opener.open(f"http://127.0.0.1:{port}/orders/new").read().decode()
    cid1 = re.search(r'value="([a-f0-9\-]+)"[^>]*>CUST-01', new_ord_html).group(1)
    cid2 = re.search(r'value="([a-f0-9\-]+)"[^>]*>CUST-02', new_ord_html).group(1)

    items1 = json.dumps([
        {"product_id": None, "product_name": "Oli Hidrolik ISO VG 68 (Drum 209L)", "unit_code": "DRUM", "qty": 3, "unit_price": 6200000, "unit_cost": 5100000, "item_note": "Pengiriman dermaga"},
        {"product_id": None, "product_name": "Filter Oli Heavy Duty Caterpillar", "unit_code": "PCS", "qty": 10, "unit_price": 385000, "unit_cost": 275000, "item_note": ""},
    ])
    det1 = opener.open(f"http://127.0.0.1:{port}/orders/new", data=urllib.parse.urlencode({
        "csrf_token": csrf, "customer_id": cid1, "order_date": "2026-11-10",
        "tax_percent": "0", "dp_percent": "0", "explicit_dp_amount": "0",
        "notes": "Order rutin bulanan", "items_json": items1
    }).encode()).read().decode()
    oid1 = re.search(r"/orders/([a-f0-9\-]+)/print/quotation", det1).group(1)
    opener.open(f"http://127.0.0.1:{port}/orders/{oid1}/approve-quotation", data=urllib.parse.urlencode({"csrf_token": csrf}).encode()).read()
    opener.open(f"http://127.0.0.1:{port}/orders/{oid1}/receive-po", data=urllib.parse.urlencode({
        "csrf_token": csrf, "po_number": "PO-BTU-26-088", "po_received_at": "2026-11-11"
    }).encode()).read()

    items2 = json.dumps([
        {"product_id": None, "product_name": "Grease Lithium EP-2 (Pail 16Kg)", "unit_code": "PAIL", "qty": 12, "unit_price": 950000, "unit_cost": 760000, "item_note": ""},
    ])
    det2 = opener.open(f"http://127.0.0.1:{port}/orders/new", data=urllib.parse.urlencode({
        "csrf_token": csrf, "customer_id": cid2, "order_date": "2026-12-20",
        "tax_percent": "11", "dp_percent": "30", "explicit_dp_amount": "0",
        "notes": "Prospek proyek baru", "items_json": items2
    }).encode()).read().decode()
    oid2 = re.search(r"/orders/([a-f0-9\-]+)/print/quotation", det2).group(1)

    return proc, {"cid1": cid1, "cid2": cid2, "oid1": oid1, "oid2": oid2}


def login_browser(page, base_url: str):
    page.goto(f"{base_url}/login", wait_until="networkidle")
    page.fill('input[name="username"]', "admin")
    page.fill('input[name="password"]', "SilemDemo2026!")
    page.click('button[type="submit"]')
    page.wait_for_load_state("networkidle")


def record_video_1(base_url: str, tmp_dir: Path):
    work = tmp_dir / "v1"
    work.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/google-chrome", headless=True, args=["--no-sandbox"])
        ctx = browser.new_context(viewport={"width": 1280, "height": 720}, record_video_dir=str(work), record_video_size={"width": 1280, "height": 720})
        ctx.add_init_script(CURSOR_INIT_JS)
        page = ctx.new_page()
        d = TutorialDirector(page, work)

        page.goto(f"{base_url}/login", wait_until="networkidle")
        d.narrate_step(
            "LANGKAH 1",
            "Masuk ke aplikasi PT. SILEM DELAPAN JAYA menggunakan akun Anda",
            "Selamat datang di panduan aplikasi PT Silem Delapan Jaya. Pertama, masukkan username dan password Anda, lalu klik tombol Masuk ke Dashboard.",
            lambda: (
                d.move_to_locator(page.locator('input[name="username"]'), click=True),
                page.fill('input[name="username"]', "admin"),
                d.move_to_locator(page.locator('input[name="password"]'), click=True),
                page.fill('input[name="password"]', "SilemDemo2026!"),
                d.move_to_locator(page.locator('button[type="submit"]'), click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 2",
            "Dari Dashboard, klik tombol + Penawaran Baru untuk membuat penawaran",
            "Di halaman Dashboard Anda dapat memantau omzet, profit, dan piutang secara real-time. Untuk membuat penawaran baru, arahkan kursor dan klik tombol Penawaran Baru di pojok kanan atas.",
            lambda: (
                d.move_to_locator(page.locator('a[href="/orders/new"]').first, click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 3",
            "Pilih Customer dan ketik nama barang di kolom pencarian item",
            "Pilih perusahaan customer terlebih dahulu. Selanjutnya ketik nama atau SKU barang pada kolom item. Sistem otomatis menampilkan daftar produk beserta harga khusus customer atau harga default termahal.",
            lambda: (
                d.move_to_locator(page.locator('#customerSelect'), click=False),
                page.locator('#customerSelect').select_option(index=1),
                page.wait_for_timeout(300),
                page.evaluate("document.querySelector('.f-name')?.scrollIntoView({block:'center'})"),
                page.wait_for_timeout(250),
                d.move_to_locator(page.locator('.f-name').first, click=True),
                page.locator('.f-name').first.type("Oli Hidrolik", delay=55),
                page.wait_for_timeout(450),
                d.move_to_locator(page.locator('.item-opt').first, click=True),
                d.move_to_locator(page.locator('.f-qty').first, click=True),
                page.locator('.f-qty').first.fill("2"),
            ),
        )

        d.narrate_step(
            "LANGKAH 4",
            "Klik Simpan Penawaran — status otomatis menunggu ACC Owner",
            "Setelah item dan jumlah sesuai, klik Simpan Penawaran. Sistem otomatis membuat nomor surat penawaran resmi dengan status Menunggu ACC Owner.",
            lambda: (
                d.move_to_locator(page.locator('button:has-text("Simpan Penawaran")'), click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 5",
            "Owner klik ACC Penawaran untuk menyetujui penawaran resmi",
            "Sebagai Owner, Anda cukup klik tombol hijau ACC Penawaran agar penawaran disetujui dan siap dikirim ke customer.",
            lambda: (
                d.move_to_locator(page.locator('form[action$="/approve-quotation"] button[type="submit"]'), click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 6",
            "Klik Kirim WA Penawaran — lengkap rincian item, Link Publik & Nomor Cadangan",
            "Klik tombol hijau Kirim WA Penawaran. Jendela WhatsApp otomatis berisi rincian item, total harga, serta link penawaran publik. Jika nomor utama tidak aktif, Anda dapat langsung memilih nomor cadangan atau mengetik nomor lain.",
            lambda: (
                d.move_to_locator(page.locator('button:has-text("Kirim WA Penawaran")'), click=True),
                page.wait_for_timeout(1200),
                d.move_to_locator(page.locator('#waComposerModal button:has-text("Tutup")'), click=True),
            ),
        )

        video_path = Path(page.video.path())
        ctx.close()
        browser.close()

    compose_final_video(
        video_path, d.cues,
        OUT_DIR / "tutorial-1-order-b2b.mp4",
        OUT_DIR / "tutorial-1-order-b2b.vtt",
    )


def record_video_2(base_url: str, tmp_dir: Path, seed_ids: dict):
    work = tmp_dir / "v2"
    work.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/google-chrome", headless=True, args=["--no-sandbox"])
        ctx = browser.new_context(viewport={"width": 1280, "height": 720}, record_video_dir=str(work), record_video_size={"width": 1280, "height": 720})
        ctx.add_init_script(CURSOR_INIT_JS)
        page = ctx.new_page()
        login_browser(page, base_url)
        page.goto(f"{base_url}/orders/{seed_ids['oid2']}", wait_until="networkidle")
        d = TutorialDirector(page, work)

        d.narrate_step(
            "LANGKAH 1",
            "Masukkan Nomor PO Customer lalu klik Terima PO & Terbitkan Invoice + SJ",
            "Saat customer menyetujui penawaran, buka detail order lalu isi Nomor PO Customer. Klik Terima PO untuk otomatis menerbitkan nomor Surat Jalan dan Invoice.",
            lambda: (
                d.move_to_locator(page.locator('form[action$="/approve-quotation"] button[type="submit"]'), click=True),
                page.wait_for_load_state("networkidle"),
                d.move_to_locator(page.locator('input[name="po_number"]'), click=True),
                page.fill('input[name="po_number"]', "PO-MEM-26-105"),
                d.move_to_locator(page.locator('form[action$="/receive-po"] button[type="submit"]'), click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 2",
            "Klik sub-navigasi Surat Jalan (DO) di sidebar kiri",
            "Navigasi order kini dipisahkan rapi menjadi Penawaran, PO, Surat Jalan, dan Invoice. Klik menu Surat Jalan di sidebar untuk memproses pengiriman.",
            lambda: (
                d.move_to_locator(page.locator('a[href="/orders?stage=delivery"]').first, click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 3",
            "Tarik data PO ter-ACC otomatis ke form Surat Jalan",
            "Pilih Order yang sudah di-ACC pada menu tarik data. Seluruh rincian barang otomatis muncul tanpa ketik ulang. Isi nama penerima lalu klik Simpan Surat Jalan.",
            lambda: (
                d.move_to_locator(page.locator('#pullDoSelect'), click=False),
                page.locator('#pullDoSelect').select_option(index=1),
                page.wait_for_timeout(700),
                d.move_to_locator(page.locator('#pullDoReceiver'), click=True),
                page.fill('#pullDoReceiver', "Pak Surya (Gudang)"),
                d.move_to_locator(page.locator('#pullDoForm button[type="submit"]'), click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 4",
            "Buka sub-navigasi Invoice & Tagihan lalu tarik data Invoice",
            "Sekarang klik sub-navigasi Invoice dan Tagihan di sidebar, lalu pilih order ter-ACC untuk menarik rincian tagihan, total, dan sisa piutang.",
            lambda: (
                d.move_to_locator(page.locator('a[href="/orders?stage=invoice"]').first, click=True),
                page.wait_for_load_state("networkidle"),
                d.move_to_locator(page.locator('#pullInvSelect'), click=False),
                page.locator('#pullInvSelect').select_option(index=1),
                page.wait_for_timeout(700),
                d.move_to_locator(page.locator('#pullInvDetailBtn'), click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 5",
            "Catat Pembayaran (DP / Termin / Lunas) & cetak nota A4 berlogo PT. SILEM DELAPAN JAYA",
            "Di bagian Pembayaran, klik Simpan Pembayaran untuk mencatat pelunasan. Anda juga dapat klik Print Invoice untuk mencetak nota A4 resmi berlogo PT Silem Delapan Jaya.",
            lambda: (
                d.move_to_locator(page.locator('form[action$="/payments"] button[type="submit"]'), click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        video_path = Path(page.video.path())
        ctx.close()
        browser.close()

    compose_final_video(
        video_path, d.cues,
        OUT_DIR / "tutorial-2-po-do-invoice.mp4",
        OUT_DIR / "tutorial-2-po-do-invoice.vtt",
    )


def record_video_3(base_url: str, tmp_dir: Path):
    work = tmp_dir / "v3"
    work.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/google-chrome", headless=True, args=["--no-sandbox"])
        ctx = browser.new_context(viewport={"width": 1280, "height": 720}, record_video_dir=str(work), record_video_size={"width": 1280, "height": 720})
        ctx.add_init_script(CURSOR_INIT_JS)
        page = ctx.new_page()
        login_browser(page, base_url)
        d = TutorialDirector(page, work)

        d.narrate_step(
            "LANGKAH 1",
            "Klik Customer & Harga Khusus untuk atur harga per customer dan kirim Rekap Bulk WA",
            "Untuk mengatur harga khusus per customer atau mengirim rekapan penjualan secara bulk, klik menu Customer dan Harga Khusus di sidebar kiri.",
            lambda: (
                d.move_to_locator(page.locator('a[href="/customers"]').first, click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        d.narrate_step(
            "LANGKAH 2",
            "Klik WA Semua / WA Tagihan untuk mengirim rekapan transaksi customer secara bulk",
            "Pada tabel customer, klik tombol hijau WA Semua untuk langsung merangkum seluruh transaksi dan sisa tagihan customer tersebut ke pesan WhatsApp.",
            lambda: (
                d.move_to_locator(page.locator('button:has-text("WA Semua")').first, click=True),
                page.wait_for_timeout(1200),
                d.move_to_locator(page.locator('#waComposerModal button:has-text("Tutup")'), click=True),
            ),
        )

        d.narrate_step(
            "LANGKAH 3",
            "Buka menu Smart Bisnis AI untuk follow-up customer & tagihan otomatis",
            "Sekarang klik menu Smart Bisnis AI. Di sini langsung tampil daftar customer yang perlu di-follow-up beserta tombol WA Follow-Up dan daftar invoice yang perlu ditagih.",
            lambda: (
                d.move_to_locator(page.locator('a[href="/smart-ai"]').first, click=True),
                page.wait_for_load_state("networkidle"),
                page.evaluate("window.scrollBy(0, 320)"),
                page.wait_for_timeout(600),
            ),
        )

        d.narrate_step(
            "LANGKAH 4",
            "Klik tab Tagihan & Simulator untuk uji skenario kenaikan omzet & profit",
            "Pada tab Tagihan dan Simulator, Anda dapat menggeser slider harga jual, efisiensi HPP, dan target closing prospek untuk melihat proyeksi pertumbuhan bisnis.",
            lambda: (
                d.move_to_locator(page.locator('a[href*="/smart-ai?tab=finance"]').first, click=True),
                page.wait_for_load_state("networkidle"),
                d.move_to_locator(page.locator('#simPrice'), click=False),
                page.locator('#simPrice').fill("8"),
                page.locator('#simPrice').dispatch_event("input"),
                page.wait_for_timeout(500),
            ),
        )

        d.narrate_step(
            "LANGKAH 5",
            "Klik Pengaturan untuk ubah profil PT, palet warna tema, role user & password",
            "Terakhir, tombol Pengaturan di pojok kanan atas memungkinkan Anda mengubah profil perusahaan, warna tema, hak akses per role, hingga mengganti password admin kapan saja.",
            lambda: (
                d.move_to_locator(page.locator('a[href="/settings"]').first, click=True),
                page.wait_for_load_state("networkidle"),
            ),
        )

        video_path = Path(page.video.path())
        ctx.close()
        browser.close()

    compose_final_video(
        video_path, d.cues,
        OUT_DIR / "tutorial-3-crm-ai-settings.mp4",
        OUT_DIR / "tutorial-3-crm-ai-settings.vtt",
    )


def main():
    tmp = Path(tempfile.mkdtemp(prefix="silem_tut_studio_"))
    port = 18915
    base_url = f"http://127.0.0.1:{port}"
    proc = None
    try:
        proc, seed_ids = seed_demo_server(port, tmp)
        skip = os.environ.get("SKIP_EXISTING") == "1"
        if not (skip and (OUT_DIR / "tutorial-1-order-b2b.mp4").exists()):
            print("Recording Video 1...", flush=True)
            record_video_1(base_url, tmp)
        if not (skip and (OUT_DIR / "tutorial-2-po-do-invoice.mp4").exists()):
            print("Recording Video 2...", flush=True)
            record_video_2(base_url, tmp, seed_ids)
        if not (skip and (OUT_DIR / "tutorial-3-crm-ai-settings.mp4").exists()):
            print("Recording Video 3...", flush=True)
            record_video_3(base_url, tmp)
        print("ALL 3 TUTORIAL VIDEOS GENERATED SUCCESSFULLY!", flush=True)
        for f in sorted(OUT_DIR.glob("*")):
            print(f" - {f.name}: {f.stat().st_size / 1024:.1f} KB")
    finally:
        if proc:
            proc.terminate()
            proc.wait(timeout=5)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
