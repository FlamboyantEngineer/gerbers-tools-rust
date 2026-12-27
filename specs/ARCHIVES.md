# Archives

Code: `src/odb/archive.rs`, public as `odb::archive`, and `src/odb/entries.rs`. The functions serve ODB++ jobs, and any program that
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
- **1.6** To read an ODB++ job no file of its archive is copied: those of a tar are read where they lie, and a file of a
  ZIP is unpacked when the board needs it, one at a time. So damage in a file that the board does not need is not noticed; in one that it
  needs it is an error (GT-ARCHIVE-3.3). `unpack` checks every file.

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

- **3.1** An archive unpacks to at most `Limits::unpacked` bytes and `Limits::entries` files. They are 1 GiB
  (`MAX_UNPACKED`) and 500 000 (`MAX_ENTRIES`) unless the caller sets them. For an ODB++ job in a ZIP only the files in the
  folders of the job count.
- **3.2** The compressed files inside one ODB++ job share as many bytes again. Past it they read as missing, with the
  error diagnostic `odb.job.too-large`.
- **3.3** A damaged archive (`Error::Damaged`), one that is not supported (`Unsupported`: ZIP64, a password, another
  method), or one past a limit (`TooLarge`), is an error; no
  part of it is returned. A tar cut inside a header is damaged, one without its end blocks is not.
- **3.4** A long name or pax header of a tar holds at most 1 MiB (`MAX_NAME_RECORD`). An archive with a
  longer one is refused (`TooLarge`).

## GT-ARCHIVE-4 Asking for a job

`odb::is_job_archive_in` tells whether an archive holds an ODB++ job from any reader that can seek, such as a file.

- **4.1** A zip is answered from its directory and a tar from its headers. The contents of the files are not read.
- **4.2** A gzip stream around a tar is inflated in a window of 64 KiB up to the job's matrix, so memory does not grow
  with the archive. Without a job it is read up to `MAX_UNPACKED`. What is packed and is no tar is left after its
  first window.
- **4.3** A `compress` stream, or a ZIP inside gzip, is unpacked in memory, if it has at most 1 GiB.
- **4.4** An archive that is damaged before its matrix, or past a limit, holds no job. Damage after it, or in the
  contents of a file, is not noticed. An error is one of the reader.
