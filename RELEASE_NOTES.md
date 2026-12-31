# We-App v0.24.62

## Yang baru
- Popup update sekarang muncul lagi untuk yang sudah terlanjur di v0.24.61 awal: versi ini membawa perbaikan lengkap video tempel dan video status, jadi tidak lagi terjebak di build v0.24.61 yang belum lengkap.

## Perbaikan
- Video yang disalin dari desktop lalu ditempel di chat dinormalisasi sebelum dikirim jadi MP4 yang bisa diputar HP (H.264 + AAC, metadata di depan); yang tidak bisa diubah dikirim sebagai dokumen.
- Video status yang formatnya tidak bisa dibaca pemutar dalam aplikasi dicoba diputar tetap di dalam We-App lewat ffmpeg bila terpasang.

## What's new
- The update popup now reaches copies already on the early v0.24.61 build: this version carries the complete pasted-video and status-video fixes.

## Fixes
- A pasted desktop video is normalised to a phone-playable MP4 before sending; one that cannot be converted goes as a document.
- A status video the in-app player cannot read is tried inside We-App through ffmpeg when installed.
