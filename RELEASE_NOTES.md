# We-App v0.24.26

## Yang baru
- Wynnie AI sekarang pakai model Gemini 2.5 Flash sebagai model utama, model cadangan hanya dipakai kalau model utama lagi error
- Download update di dalam aplikasi nggak gagal EOF lagi: kalau koneksi putus di tengah, download-nya lanjut dari byte terakhir, bukan ngulang dari nol

## What's new
- Wynnie AI now runs on Gemini 2.5 Flash as its main model, with the fallback model used only when the main one errors
- In-app update downloads no longer fail with an EOF error: a dropped connection resumes from the last byte instead of restarting from zero
