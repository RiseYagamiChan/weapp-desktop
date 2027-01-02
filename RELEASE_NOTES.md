# We-App v0.24.67

## Yang baru
- Multi-window sekarang stabil untuk dua akun atau lebih: tiap jendela akun punya state sendiri, jadi membuka emoji/stiker, scroll, seleksi, balas/edit, preview, dan pencarian di satu jendela tidak lagi mengganggu jendela lain.

## Perbaikan
- Picker emoji/stiker di jendela akun kedua sekarang bisa dibuka; sebelumnya aksinya mendarat di jendela utama sehingga picker tidak pernah muncul.
- Presence tiap akun mengikuti jendelanya sendiri, sinkronisasi besar satu akun tidak lagi membekukan semua jendela, dan akun yang sama tidak bisa dibuka dobel di dua jendela.

## What's new
- Multi-window is now stable for two or more accounts: each account window keeps its own state, so emoji/sticker picker, scroll, selection, reply/edit, preview, and search in one window no longer disturb another.

## Fixes
- The emoji/sticker picker in a second account window now opens; its action previously landed on the main window, so the picker never appeared.
- Each account's presence follows its own window, one account's large sync no longer freezes every window, and the same account cannot be opened twice in two windows.
