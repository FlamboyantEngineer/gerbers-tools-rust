# Archives

Code: `src/odb/archive.rs`, public as `odb::archive`. The functions serve ODB++ jobs, and any program that
wants to look into a packed Gerber set.

## GT-ARCHIVE-1 Containers

- **1.1** `sniff` tells containers by their first bytes, never by name: gzip, Unix `compress`, ZIP, tar (`ustar`,
  or an old header whose checksum is right), or plain.
- **1.2** `unpack` returns all files as path and contents, in archive order, without folders. A gzip or
  `compress` layer around a tar or ZIP is undone, one layer only. A compressed single file gives one
  entry, named without its `.tgz`, `.gz`, `.z` or `.Z`. Plain bytes give one entry with the name as given.
- **1.3** `entry_names` gives the same names without unpacking the files of a ZIP.
- **1.4** Archives inside an archive are not opened; the ODB++ reader unpacks single gzip and `compress` files.
- **1.5** Paths are returned as written, `\` in a ZIP as `/`. They may be absolute or hold `..`: a caller that
  writes them to disk must check them.

## GT-ARCHIVE-2 Formats

- **2.1** gzip: any number of members, joined. The CRC-32 and the length of each must match. Zero bytes after the
  last member are ignored, others refused.
- **2.2** ZIP: stored and deflated entries, by the central directory; size and CRC-32 must match. ZIP64,
  encryption and other methods are not supported.
- **2.3** tar: regular files, with GNU long names, pax `path` records, `ustar` prefixes and base-256 sizes. Links
  and devices are skipped. A GNU header (`ustar  `) has no prefix: it can hold access times there.
  Header checksums are only used to recognise an old tar.
- **2.4** `compress`: 9 to 16 bits, with and without block mode.

## GT-ARCHIVE-3 Limits and errors

- **3.1** An archive unpacks to at most 1 GiB (`MAX_UNPACKED`) and 500 000 files (`MAX_ENTRIES`).
- **3.2** The compressed files inside one ODB++ job share a further 1 GiB. Past it they read as missing, with the
  error diagnostic `odb.job.too-large`.
- **3.3** A damaged or unsupported archive (`Error::Archive`), or one past a limit (`TooLarge`), is an error; no
  part of it is returned. A tar cut inside a header is damaged, one without its end blocks is not.
