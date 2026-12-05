# Changelog

## 0.1.1

- Fixed screens being skipped when their DXVA2 physical handle is `0`, even though Windows had confirmed the acquisition. That value is now accepted and checked with DDC/CI readouts. No need to delete config or state when updating. See the [enumeration regression test](docs/WINDOWS_VALIDATION.md#regresión-de-enumeración-y-reinicio-011).

## 0.1.0

- First release.
