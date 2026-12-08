# ztwk — Smart Windows RAM Tweaking Engine (Rust)

`ztwk` adalah engine dan CLI ringan berbahasa Rust untuk menekan pemakaian RAM aplikasi di Windows **tanpa mengorbankan performa saat aplikasi sedang aktif dipakai**.

## Arsitektur Kode

Struktur proyek dipisah antara **library engine** (`src/lib.rs`) dan **CLI frontend** (`src/main.rs`) supaya mudah dibaca dan siap dihubungkan ke GUI (`egui` / `Tauri` / System Tray) di masa depan:

```text
src/
├── lib.rs              # Public API library (re-export engine, error, format)
├── error.rs            # Tipe error terstruktur (ZtwkError)
├── format.rs           # Helper format ukuran RAM (MiB/GiB) & normalisasi nama app
├── cli.rs              # Definisi argumen & subcommand CLI (clap)
├── display.rs          # Helper tampilan terminal & runner Smart Watch
├── menu.rs             # Menu interaktif CLI (jalan otomatis saat tanpa argumen)
├── main.rs             # Entrypoint CLI (`ztwk.exe`)
├── bin/ztwk-gui/       # Native GUI ringan berbasis egui (`ztwk-gui.exe`)
│   ├── main.rs         # Window bootstrap (tanpa jendela console di release)
│   ├── app.rs          # Dashboard real-time CPU/RAM + tabel app + Smart Watch
│   └── widgets.rs      # Komponen UI (sparkline grafik, card, badge)
└── engine/
    ├── mod.rs          # MemoryEngine & SmartWatcher (100% safe Rust + anti-thrash)
    ├── models.rs       # Struct & enum domain (AppGroup, WatchPolicy, TweakReport, dll.)
    ├── safety.rs       # Proteksi proses kritis Windows (dwm, audiodg, svchost) & self-guard
    └── win32.rs        # Wrapper aman (RAII) untuk semua panggilan unsafe Win32 API
```

## Cara Pakai

### 1. Mode Menu Interaktif (Paling Mudah)
Cukup jalankan `ztwk.exe` tanpa argumen (atau double-click `target\release\ztwk.exe`):

```powershell
.\target\release\ztwk.exe
```

Menu akan langsung muncul dengan daftar aplikasi bernomor `[1]`, `[2]`, dst., sehingga kamu tinggal ketik angka untuk Trim, Limit, Smart Watch, atau Reset.

### 2. Mode Perintah Langsung (Direct CLI)

```powershell
# 1. Lihat daftar aplikasi terkelompok beserta RAM-nya
cargo run -- list --top 15
cargo run -- list --filter discord

# 2. Trim RAM langsung untuk aplikasi tertentu (sebelum vs sesudah)
cargo run -- trim discord

# 3. Pasang Soft Limit 150 MiB + Memory Priority rendah (aman untuk performa)
cargo run -- limit discord --max-mb 150 --mode soft --priority low

# 4. Smart Watch: otomatis hemat RAM saat Discord/Chrome di background,
#    dan langsung kembalikan Normal saat kamu klik balik ke aplikasinya!
cargo run -- watch discord chrome --max-mb 150 --priority low --efficiency

# 5. Kembalikan pengaturan default Windows untuk suatu aplikasi
cargo run -- reset discord
```
