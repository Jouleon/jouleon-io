# jouleon-sketch-parts

Finds the parts in the photo of a hand-drawn circuit, on the device and without a network
connection: a grey image in; boxes with the kind of symbol, the side of the first pin and a score
out. Used by `jouleon_io::sketch::find_parts`; the wires between the parts are the work of
[`jouleon-sketch`](../jouleon-sketch/README.md).

- A small neural network of our own (3.2 million weights, 3.3 MB in the crate), trained from
  scratch. The network is computed in plain Rust: no machine learning library, no threads, no I/O.
- 16 kinds: resistor, capacitor, inductor, diode, voltage and current source, switch, MOSFET, IGBT,
  transformer, operational amplifier, ground, terminal, writing (only where it is, it is not read),
  bipolar transistor and other symbols.
- Training data: photos of the dataset CGHD and drawn symbols; source, licence, scripts and the
  held-out photos in [training/](training/README.md).

## Measured

Photos of CGHD that the training did not see (`training/evaluate.py`, weights of 2026-12-27), boxes
as `find_parts` takes them. Not counted: the writing, symbols inside the frame of an integrated
circuit, a relay or an optocoupler, and the windings of a transformer.

| Photos | Symbols | Found | Found, right kind | Boxes without a symbol, per photo |
|--------|---------|-------|-------------------|-----------------------------------|
| 188 photos of two people of whom the training saw nothing | 3183 | 95 % | 86 % | 1.4 |
| 149 photos of circuits the training did not see | 4720 | 92 % | 85 % | 2.6 |
| 86 of the first ones with drawn IGBTs, MOSFETs and current sources put in | 2012 | 94 % | 84 % | 2.5 |

- Good: capacitors, diodes, grounds, transformers (90 to 100 % right). Weak: switches (54 to 60 %)
  and inductors (58 %), which are drawn in many ways; voltage sources (85 % and 52 %, in the second set
  often taken for another symbol), terminals (88 % and 61 %), symbols of other kinds (79 % and 68 %) and,
  in the set with drawn symbols put in, MOSFETs (74 %; 82 % and all 24 in the photos as they are) and
  IGBTs (73 %, all of them drawn, some taken for bipolar transistors).
- Resistors depend on the hand: 97 % in the second set, 81 % in the first, where a tight zigzag is
  often taken for a capacitor. A battery of two lines looks like a capacitor too.
- The direction is right for 95 % and 91 % of the symbols whose direction the dataset names, mostly
  diodes. `find_parts` takes a direction only if the network is sure of it (800 of 810 right) and
  leaves the others to the user. The directions of transistors and current sources are only checked
  on drawn symbols (IGBT 38 of 41, MOSFET 29 of 32, current source 15 of 21); that of an operational
  amplifier was never measured, so `find_parts` leaves it to the user.
- Not every mistake is asked: `jouleon_io::sketch` asks about 15 to 20 % of the boxes of parts it
  knows, which catches six of ten wrong ones. 6 to 9 % of the boxes it does not ask about are wrong
  (10 % in the set with drawn symbols), so the result has to be compared with the photo. Symbols
  Jouleon has no part for are always asked.
- From the photo to the nets without any help, together with `jouleon-sketch`: 83 of 91 nets in the
  seven test photos (`tests/find_parts.rs` of jouleon-io).

The figures flatter a little: the thresholds were chosen on the same photos, and the dataset has
several photos of each drawing. Drawings of other people can turn out worse. A photo takes about
1.2 s on one core of a cloud machine (2.3 GHz).

Part of [Jouleon](https://github.com/jouleon/jouleon). Licence: AGPL-3.0-or-later or commercial,
see [LICENSING.md](https://github.com/jouleon/jouleon/blob/main/LICENSING.md).
