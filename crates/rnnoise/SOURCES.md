# Where this RNNoise comes from

Zrzur Voice uses the same RNNoise as the Zrzur app's calls, so the two
sound the same. The app takes RNNoise from `livekit-rnnoise-processor@3.0.2`
(github.com/Dadadah/livekit-rnnoise-processor, commit `5edbd8a0`), which
builds xiph/rnnoise with its smaller ("little") model into a WebAssembly
file. This crate builds the same C code and the same model natively.

## The C code: `csrc/`

- xiph/rnnoise at commit `372f7b4b76cde4ca1ec4605353dd17898a99de38`
  (https://gitlab.xiph.org/xiph/rnnoise, mirrored at github.com/xiph/rnnoise),
  the commit that livekit-rnnoise-processor@3.0.2 builds.
- Files taken unchanged from `src/` and `include/`: denoise.c, rnn.c,
  pitch.c, kiss_fft.c, celt_lpc.c, nnet.c, nnet_default.c,
  parse_lpcnet_weights.c, rnnoise_tables.c, their headers, x86/*.h and
  rnnoise.h.
- `rnnoise_data.h` is the little model's header from the model archive
  below. `rnnoise_data.c` holds only `init_rnnoise()` from the model's
  `rnnoise_data_little.c` (the function that wires the weights to the
  layers); the weights are not compiled in, they are loaded from the blob.
- Built with `USE_WEIGHTS_FILE`, `DISABLE_DEBUG_FLOAT` and `RNNOISE_BUILD`
  (`build.rs`). `DISABLE_DEBUG_FLOAT` is RNNoise's configure default and what
  the app's build uses: the network runs on its int8 weights.

## The model: `model/rnnoise-little-0b50c45.bin`

- From https://media.xiph.org/rnnoise/models/rnnoise_data-0b50c45.tar.gz
  (SHA-256 `4AC81C5C0884EC4BD5907026AAAE16209B7B76CD9D7F71AF582094A2F98F4B43`),
  the model that commit `372f7b4` names in `model_version`.
- Made from its `rnnoise_data_little.c` with `tools/make_blob.py`
  (`python -I tools/make_blob.py rnnoise_data_little.c out.bin`): the
  binary format RNNoise's own `write_weights.c` writes, read from the model's
  numbers as text. 43 arrays, 804 864 bytes,
  SHA-256 `92D017C4C95E834C06534E916EE876DF4A49890D37D3F398D6EA4EC0E1DA9EAF`.
- Checked against the app: 41 of the 43 arrays are found byte for byte in
  the app's `rnnoise.wasm` (livekit-rnnoise-processor@3.0.2). The other
  two (`gru1_input_scale`, `gru3_input_scale`) have runs of zeros that
  the WebAssembly build leaves out of its data; every non-zero stretch of
  them is found as well.

## Licence

RNNoise and its models: BSD 3-Clause, see `COPYING`
(© Jean-Marc Valin, Xiph.Org Foundation, Mozilla, Amazon and others).
The Rust wrapper (`src/`, `build.rs`) is part of Zrzur Voice, AGPL-3.0-only.

## Updating

Take a new rnnoise commit only together with the app (when its
livekit-rnnoise-processor moves), copy the same files, rebuild the blob from
the model the commit names, and update the hashes above.
