# Test data

- `kinds.json`: kind of every part (names as in the files there) in the test photos of
  `jouleon-sketch` (`../../../jouleon-sketch/tests/data`, CGHD, CC BY 4.0, see the README there),
  from the annotation of the dataset, which has no class for the six IGBTs of `C222_D1_P1`; those
  were named from the photo. The circuits of these photos were held out of the training.
- `network.json`: output of the network computed by PyTorch from `model/parts.bin`
  (`training/reference.py`), the independent check of `src/net.rs`.
