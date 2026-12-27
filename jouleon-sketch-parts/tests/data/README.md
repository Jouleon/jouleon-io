# Test data

- `kinds.json`: kind of every part (names as in the files there) in the test photos of
  `jouleon-sketch` (`../../../jouleon-sketch/tests/data`, CGHD, source and licence in the README there),
  from the annotation of the dataset, which has no class for the six IGBTs of `C222_D1_P1`; those
  were named from the photo. The circuits of these photos were held out of the training.
- `ink.json`: ink of a drawn picture computed by OpenCV (`training/ink.py`), the independent check
  of `src/ink.rs`.
- `network.json`: output of the network computed by PyTorch from `model/parts.bin`
  (`training/reference.py`), the independent check of `src/net.rs`.
