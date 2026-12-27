# Test photos

Photos of hand-drawn circuits from the dataset CGHD (F. Thoma, J. Bayer, Y. Li, A. Dengel, "A
Public Ground-Truth Dataset for Handwritten Circuit Diagram Images", ICDAR 2021 workshops),
published by the authors on [Zenodo](https://zenodo.org/records/17469897) under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The files were taken from the copy at
[Hugging Face](https://huggingface.co/datasets/lowercaseonly/cghd), whose page names older licences
(CC BY 3.0 in its metadata, CC BY-SA 3.0 in its text). Changes: converted to grey, reduced to
at most 1600 px, saved again as JPEG. The files keep their names (`C<circuit>_D<drawing>_P<photo>`).

Each `.json` file holds the part boxes and the label boxes of the dataset's annotation (px of the
reduced photo; part names are ours) and `nets`: the nets **read from the photo by hand** before
the program ran, never taken from its output. Symbols the tracing cannot use (frames around a
transformer, a lamp cut in two boxes) are left out. For `C182` and `C222` the boxes were read from
the reduced photo by a language model (Claude Opus 5.6) that did not know the annotation.

| Photo | Why |
|-------|-----|
| `C126_D1_P1` | forward converter with a transformer of three windings, shadow |
| `C138_D1_P1` | buck-like converter, few parts |
| `C91_D1_P1` | squared paper |
| `C161_D1_P1` | dark photo, five crossings without a dot, writing on a wire |
| `C170_D1_P1` | many parts, crossings |
| `C182_D1_P1` | resonant converter with bridge rectifiers, lined paper, shadow |
| `C222_D1_P1` | three-phase converter with six IGBTs, squared paper on a dark table |
