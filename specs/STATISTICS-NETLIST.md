# Netlist comparison coverage

What the comparison of the copper with a reference netlist covers, and what it leaves open.
`SetRead::netlist_coverage()` gives it for a Gerber set and `odb::JobRead::netlist_coverage()` for an ODB++ job, both as a
`NetlistCoverage`. `statistics::netlist::coverage` takes measurements that the caller has already. All of it comes from the
`NetlistReport` that reading made; nothing is compared again.

Code: `src/statistics/netlist.rs`, `src/netlist.rs` (`CheckCoverage`), `src/odb/netlist.rs`. Tests:
`tests/statistics_netlist.rs`.

## GT-STAT-3 Netlist comparison coverage

- **3.1** `sources` has each reference netlist: the IPC-D-356 files of a set, or the netlist of the step that was read
  (GT-ODB-12). `nets` counts the names in it, `pins` the pairs of a designator and a pin without vias, and `test_points` all
  test records, also those without a net and tooling holes. An ODB++ netlist names no pins, so `pins` is `None` there, with
  `gerber.statistics.no-pins`.
- **3.2** `shift_x_mm` and `shift_y_mm` are how far the netlist was moved after `mirrored` (GT-NET-2), 0 when it lies on the
  board as it is. They are `None` when there was nothing to compare or fewer than half of the points fit.
  `residual_x_mm` and `residual_y_mm` are the medians of the way from each compared point to the nearest pad or hole within
  50 µm, after the shift; `None` without one. The registration of a file is the shift with the residual.
- **3.3** Every point with a net that counts for copper (GT-NET-1.2) is one of three. It is ambiguous when its copper also has another net, or when it is on several
  pieces of copper that nothing joins; the two lands of an unplated hole are not ambiguous. It is unmatched when it is on no
  copper within its reach (GT-NET-4.1). Otherwise it is matched. Shares are of the points of the same row.
- **3.4** `side_points` are the points that can be touched from the top only and from the bottom only (GT-NET-1.3),
  `both_side_points` the holes that can be touched from both sides, and `other_points` those of an inner layer and those
  whose record has no side. The rows add up to `points`. The match rate of a side is `matched.percent` of its row.
- **3.5** `short_check` and `open_check` count the nets that the netlists name, each once over all files. A net failed when
  it is in a short, or open. A net that did not fail is unchecked when one of its points is on no copper, when none is on
  any, or when a plated hole joins its copper to a layer that is not followed: a negative plane, a copper layer
  without a file, or one that was left out (GT-NET-3.2). With a negative plane no net is checked for being open
  (GT-NET-4.4). All others are checked, failed ones too, so `checked` and `unchecked` add up to `nets`. The notes
  `gerber.statistics.unchecked-shorts` and `unchecked-opens` count the unchecked ones.
- **3.6** `shorts` counts pieces of copper with several nets, `open_nets` the nets on pieces that nothing joins,
  `split_objects` the objects cut into parts on different nets, and `unplaced_points` the points on no copper. The first
  three are `None` when nothing was found and no net was checked, which is not the same as none.
- **3.7** `copper` has the finished copper of each layer, in the areas of `BoardStatistics::copper`, with a net and without.
  It needs no netlist: X2 attributes and `eda/data` name nets too. Where an object with a net and one without overlap,
  the net counts. Objects that the check left without a net (shorted, split or named by no point) are unknown. The copper
  of a negative plane has the net of its zones: it is known when all its zones have one, unknown without a zone, and
  `None` with `gerber.statistics.plane-nets` when only some have one.
- **3.8** In an ODB++ job the copper has the nets of `eda/data`, so its points are compared with the names on the lands
  (GT-ODB-12). A point on lands of only another net, or of none, is unmatched. A point is ambiguous when lands of its net
  and of another are there. The copper is not followed, so all nets are unchecked, with
  `gerber.statistics.copper-not-followed`.
- **3.9** Without a netlist `sources` is empty and all but `copper` is `None`, with `gerber.statistics.no-netlist`. A share of
  nothing has no percent. A report that an older version of this crate stored does not hold what was left open; the
  values that need it are `None`, with `gerber.statistics.old-report`.
