# We-App v0.24.61

## Yang baru
- Video yang disalin dari desktop lalu ditempel di chat sekarang dinormalisasi sebelum dikirim: formatnya diubah jadi MP4 yang bisa diputar HP (H.264 + AAC, metadata di depan), jadi video hasil paste tidak lagi gagal diputar di HP. Video MP4 yang sudah cocok tetap dikirim apa adanya, dan video yang tidak bisa diubah di komputer ini dikirim sebagai dokumen supaya file aslinya tetap sampai.

## Perbaikan
- Video status yang formatnya tidak bisa dibaca pemutar dalam aplikasi (misalnya HEVC) sekarang dicoba diputar tetap di dalam We-App lewat ffmpeg bila terpasang, tidak langsung dibuka di pemutar media sistem.
- Metadata video yang dikirim (durasi, ukuran, gambar sampul) sekarang dibaca dari file hasil normalisasi yang benar-benar terkirim, dan video pendek tidak lagi tercatat berdurasi 0 detik.

## What's new
- A video copied from the desktop and pasted into a chat is now normalised before sending: it becomes a phone-playable MP4 (H.264 + AAC, metadata up front), so a pasted video no longer fails to play on the phone. An MP4 that already fits is sent untouched, and a video that cannot be converted on this computer goes as a document so the original file still arrives.

## Fixes
- A status video whose format the in-app player cannot read (for example HEVC) is now tried inside We-App through ffmpeg when it is installed, instead of opening straight away in the system media player.
- The sent video's metadata (duration, size, poster frame) is now read from the normalised file actually sent, and a short video no longer reports a 0-second duration.
