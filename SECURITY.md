# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :---: |
| `0.1.x` | Yes |

## Security & Privacy Design

- **Zero Telemetry / Zero Network Calls:** IronTree performs no automatic update checks, analytics, or outbound network connections. Browser links in the `?` Help menu only open when explicitly clicked by the user.
- **Read-Only Scanning:** Both the raw NTFS `$MFT` reader (`GENERIC_READ` on `\\.\X:`) and directory walkers only read filesystem metadata. Files are never modified unless the user explicitly confirms a **Move to Recycle Bin** action.
- **No Cloud Hydration:** OneDrive / iCloud / Dropbox Files On-Demand placeholders are detected via file attributes (`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, `FILE_ATTRIBUTE_RECALL_ON_OPEN`, `FILE_ATTRIBUTE_OFFLINE`) and reparse tags without opening file contents.
- **Per-User Shell Integration:** The optional Windows Explorer context menu writes strictly under `HKCU\Software\Classes` and does not require Administrator privileges.

## Reporting a Vulnerability

If you discover a memory safety issue, parsing crash on crafted NTFS `$MFT` / filesystem inputs, path handling bug, or privilege-boundary concern:

1. **Do not** open a public issue with an active exploit.
2. Report privately via [GitHub Security Advisories](https://github.com/HAYKIR/irontree/security/advisories/new) on `HAYKIR/irontree`.
3. Include the IronTree version, OS, reproduction steps (or minimal test fixture), and impact summary.

We aim to acknowledge reports within 72 hours and coordinate a fix before public disclosure.
