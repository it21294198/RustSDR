# Frequency Navigator Update

This update adds a full-band tuning navigator below the Spectrum Analyzer for the RTL2832U/R828D receiver configuration.

- Supported tuning range in the app: 25 MHz to 1760 MHz.
- Drag the slider to choose a broad centre frequency; hardware retuning is committed when the drag ends.
- `− Step` and `+ Step` move by the selected frequency increment.
- Available steps: 1, 5, 10, 25, 50, 100, 250, 500 kHz and 1, 5, 10 MHz.
- Existing centre-frequency text entry and click-on-spectrum tuning remain.
- Tuning stays disabled while playing a recording, because the `.rsdr` file has a fixed centre frequency.

The range is the receiver range specified for this hardware. Actual reception depends on tuner performance, antenna, and RF conditions.
