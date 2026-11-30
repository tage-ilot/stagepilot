# Mac App Store: privacy answers, export compliance, age rating

For **StagePilot Live** (bundle `org.stagepilot.desktop`). These are the answers to type into App Store
Connect. **Nothing here has been entered**; Hunter signs in and clicks. The evidence for every row is in
[`privacy-data-inventory.md`](privacy-data-inventory.md); the page the store links to is
[`privacy/index.html`](privacy/index.html).

## URLs to enter

When GitHub Pages is switched on for `tage-ilot/stagepilot` (Settings > Pages > Deploy from a branch >
`main` > `/docs`; this change does not switch it on):

| Field | Value |
| --- | --- |
| Privacy Policy URL | `https://tage-ilot.github.io/stagepilot/privacy/` |
| Support URL | `https://tage-ilot.github.io/stagepilot/privacy/support.html` |
| Marketing URL (optional) | `https://tage-ilot.github.io/stagepilot/` |

Open all three in a browser first. Do not submit until they load.

## The answer (Hunter's decision, 2026-11-29)

**Answer "Yes, we collect data from this app". Do not choose "Data Not Collected".** The App Store edition
behaves like the download: nothing is gated behind Remote Access. Whenever the app runs, it enrolls
once and then checks in with our server about every 6 hours, and about once a week asks db-ip.com for
the city of its internet address (flows 1 and 2 of the inventory). Three lines of reasoning:

1. The check-in sends the computer's name (host name), a random installation ID and the rough city to
   our server; the server also sees the internet (IP) address of the connection and records the
   city, region and country it works out from it. It keeps all of this per installation (the IP
   address itself is not stored). That is "collected" in Apple's sense (sent off the device and kept).
2. It is for statistics (counting installs and where they are). It is linked to the device (the
   installation ID; the host name can contain a person's name). It is never used to track, never
   sold, never shared with a data broker.
3. It is automatic and every 6 hours, so Apple's optional-disclosure exemption does not apply to it.

What the check-in does **not** send (checked in code: `desktop.rs`, `beta_control.rs`, `http.rs`): no app
version, no operating system, no user-agent, no settings, no song or plan names.

## App Privacy: data types

"Linked" = linked to the person's identity **or device** (Apple counts a device identifier). "Tracking"
= used to track across other companies' apps or sites, or shared with data brokers: **never**.
Purposes use Apple's list. Rows marked *opt-in* happen only when the person uses that feature.

| Apple category > type | Collected | Linked | Tracking | Purpose | What and when |
| --- | --- | --- | --- | --- | --- |
| Identifiers > Device ID | **Yes** | Yes | No | Analytics; App Functionality (the Remote Access address uses the same ID) | The random installation ID and the computer's name, sent at start and every 6 hours (flow 1) |
| Location > Coarse Location | **Yes** | Yes | No | Analytics | City text from db-ip.com, sent with the check-in; the city, region and country the server works out from the connection's IP address (flows 1 and 2) |
| Other Data (the computer's name) | **Yes** | Yes | No | Analytics | The host name; it can contain a person's name (flow 1) |
| Diagnostics > Other Diagnostic Data | **Yes, opt-in** | Yes (stored under the installation ID) | No | App Functionality | Only when the person presses *Send logs to developer* (flow 6) |
| User Content > Other User Content | **Yes, opt-in, UNSURE** | Yes | No | App Functionality | The logs sent by *Send logs* may contain song titles, plan names or paths (flow 6) |
| Usage Data > Product Interaction | **Yes, opt-in** | Yes | No | App Functionality | A count of Bible passage requests per installation, only when VerseVision uses the shared Bible service (flow 5) |
| Contact Info (name, email, phone, address) | No | n/a | n/a | n/a | Never asked. The computer's name can contain a person's name: declared as Other Data above |
| User Content > Audio Data | No | n/a | n/a | n/a | The microphone yields loudness numbers; audio is never stored or sent |
| User Content > Customer Support | No | n/a | n/a | n/a | Support goes through public GitHub issues, which the app does not collect |
| Browsing History, Search History, Purchases, Financial Info, Health & Fitness, Sensitive Info, Contacts, Crash Data, Performance Data, Advertising Data | No | n/a | n/a | n/a | No SDKs, no payments (the app is free), no crash reporter. A Bible reference is looked up in real time and not kept per installation (UNSURE: the cache is keyed by reference only) |

Notes for the form:

- **Planning Center is not listed.** It is the person's own account provider; its data goes from Planning
  Center to the computer. The code stores nothing of the sign-in on the server (see the inventory, flow 4).
- **Third-party partners** (Apple asks): Cloudflare (hosting, carries Remote Access traffic), db-ip.com
  (the city lookup), Bible text providers. GitHub is not involved in the App Store edition (no updater).
  None gets data for its own use. Answer "No" to tracking and to sharing for advertising.
- **Does anything change with Remote Access off?** No. The check-in and city lookup run in both states.
  Remote Access adds the tunnel, the Remote address and its traffic through Cloudflare, nothing else
  in this table.

### Manifest (`desktop/src-tauri/mas/PrivacyInfo.xcprivacy`)

Declares the same data types as the Yes rows above (`DeviceID`, `CoarseLocation`, `OtherDataTypes`,
`OtherDiagnosticData`, `OtherUserContent`, `ProductInteraction`), all linked, none for tracking, with
the purposes in the table. `scripts/mas_configuration.test.mjs` checks it.

## Export compliance

The mas branch already decides this in `docs/mac-app-store.md` ("Export compliance") and
`mas/Info.plist` (`ITSAppUsesNonExemptEncryption` = `true`). Answers in App Store Connect:

| Question | Answer | Why |
| --- | --- | --- |
| Does your app use encryption? | **Yes** | HTTPS to our server, Planning Center and db-ip.com; the Remote tunnel |
| Is it exempt under Category 5, Part 2 (only the OS's encryption, authentication only...)? | **No** | The app carries its own TLS: rustls with ring in the engine, and the Go TLS/QUIC stack of the bundled `cloudflared`. It is not limited to what the OS provides |
| Does it use proprietary or non-standard algorithms? | **No** | TLS 1.2/1.3 (ECDHE, X25519, AES-GCM, ChaCha20-Poly1305), QUIC, HMAC-SHA256 (installation credential, helper requests), SHA-256 and PKCE, Ed25519 signature check of helper bundles, PBKDF2 for the dashboard PIN hash. All standard |
| Standard algorithms **instead of or in addition to** the OS's? | **Yes** | As above |
| Available in France? | UNSURE: Apple asks, and if yes a French declaration is needed. Leave France out of the storefront list until Hunter decides | |

Consequence: it is a self-classification (mass-market, ECCN `5D992.c`) with an **annual self-classification
report to BIS** (due February 1 of the next year). Whether StagePilot qualifies for a simpler answer is
a legal and business decision for JPL Bible Church Ministries, Inc., **UNSURE: confirm before the first
submission**; if it turns out to be exempt, set the key to `false` in `mas/Info.plist` and nothing else
changes. HTTPS-only use of Apple's own URLSession would have been exempt; this app is not built that way.

## Age rating

Apple's questionnaire (new 4+ / 9+ / 13+ / 16+ / 18+ scale). **UNSURE:** the wording and grouping
change from time to time and could not be read from here; match each line below to the live form and
answer the same way. Every answer is None or No, which gives **4+**.

| Group | Question | Answer |
| --- | --- | --- |
| In-app controls | Parental controls | No |
| In-app controls | Age assurance | No |
| Capabilities | Unrestricted web access | No (the app has no browser; it opens links in the person's default browser and shows its own local pages) |
| Capabilities | User-generated content | No (Remote Access gives the team's own phones the app's pages; there is no content shared between users) |
| Capabilities | Messaging and chat | No |
| Capabilities | Advertising | No |
| Medical or wellness | Medical or treatment information | None |
| Medical or wellness | Health or wellness topics | No |
| Sexuality or nudity | Profanity or crude humor | None |
| Sexuality or nudity | Horror or fear themes | None |
| Sexuality or nudity | Alcohol, tobacco or drug use or references | None |
| Sexuality or nudity | Mature or suggestive themes | None |
| Sexuality or nudity | Sexual content or nudity | None |
| Sexuality or nudity | Graphic sexual content and nudity | None |
| Violence | Cartoon or fantasy violence | None |
| Violence | Realistic violence | None |
| Violence | Prolonged graphic or sadistic realistic violence | None |
| Violence | Guns or other weapons | None |
| Chance-based activities | Gambling (real money) | No |
| Chance-based activities | Simulated gambling | None |
| Chance-based activities | Contests | None |
| Chance-based activities | Loot boxes | No |

The app shows text the church supplies (song titles, Bible verses it looks up); it adds no content of
its own in these categories.

## Still open (Hunter)

1. ~~Contact email~~ DONE: jplmediaarts@gmail.com.
2. ~~Effective date~~ DONE: Last updated November 29, 2026 (update when the policy changes).
3. ~~Path A, B or C~~ DECIDED: declare the check-in as it is (above).
4. The retention rule for ordinary installations: the policy says they are kept until the developer removes them or on request; a written period and an automatic deletion would be a Worker change (inventory, UNSURE 1).
5. Export compliance and France.
6. Switch on GitHub Pages (from `main`, `/docs`) and check the three URLs.
