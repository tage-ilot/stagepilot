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

## The honest position

**"Data Not Collected" is not true for the code as it is today.** With no setting for it, the app sends
a check-in every 6 hours (random installation ID, computer name, city text; the server also stores
Cloudflare's city/region/country guess and the last-seen time) and the server keeps that record without
an automatic end date for ordinary installs. Apple counts that as data collected. So the choices are:

- **A. Answer "as is"** (column 1 below). Honest today, with the code unchanged. Nothing to build.
- **B. Build recommendations 1-4 of the inventory first** (check-in only when needed, no city lookup, no
  host name, a retention rule), then answer column 2. Smaller label, a little work.
- **C. Data Not Collected.** Only true if, in addition, the `mas` edition ships **without** Remote Access,
  the shared Bible service and "Send logs" (the three features that store an identifier on the server),
  or if each of those is made to work without the server remembering anything. That changes the
  product (Hunter decided on the full app), so it is not recommended.

The privacy manifest on the mas branch (`mas/PrivacyInfo.xcprivacy`) must say the same as the label
(see "Manifest" below).

## App Privacy: data types

"Linked" = linked to the person's identity **or device** (Apple counts a device identifier). "Tracking"
= used to track across other companies' apps or sites, or shared with data brokers: **never**.
Purposes use Apple's list. Columns: **1** = as the code is now; **2** = after inventory recommendations
1-4 with Remote Access, Bible service and Send logs kept.

| Apple category > type | 1. As is | 2. After recs 1-4 | Linked | Tracking | Purpose | Source of the data |
| --- | --- | --- | --- | --- | --- | --- |
| Identifiers > Device ID | **Yes** | Yes, only once the person uses Remote Access, the Bible service or Send logs | Yes | No | App Functionality; Analytics (column 1: counting installs) | Random installation ID (flow 1) |
| Location > Coarse Location | **Yes** (city text from db-ip.com; Cloudflare city/region/country of the connection) | No (rec 2 and 3 remove both) | Yes | No | Analytics | Flows 1-2 |
| Other Data (the computer's name) | **Yes** | No (rec 3) | Yes | No | Analytics | Flow 1 |
| Diagnostics > Other Diagnostic Data | **Yes**, only when the person presses Send logs | Yes, same | Yes (stored under the installation ID; the mas manifest says "not linked": fix it) | No | App Functionality | Flow 6 |
| User Content > Other User Content | **Yes, UNSURE** (logs may contain song titles, plan names, paths) | Yes unless logs are scrubbed | Yes | No | App Functionality | Flow 6 |
| Usage Data > Product Interaction | **Yes** if the Bible service is kept (a count of passage requests per installation) | Yes | Yes | No | App Functionality (limits) | Flow 5 |
| Contact Info (name, email, phone, address) | No | No | n/a | n/a | n/a | Never asked. The computer's name can contain a person's name: declared as Other Data above. UNSURE |
| User Content > Audio Data | No | No | n/a | n/a | n/a | The microphone yields loudness numbers; audio is never stored or sent |
| User Content > Customer Support | No | No | n/a | n/a | n/a | Support goes through public GitHub issues, which are not collected by the app |
| Search History | No | No | n/a | n/a | n/a | A Bible reference is looked up in real time and not kept per installation (UNSURE: the cache is keyed by reference only) |
| Browsing History, Purchases, Financial Info, Health & Fitness, Sensitive Info, Contacts, Crash Data, Performance Data, Advertising Data | No | No | n/a | n/a | n/a | No SDKs, no payments (the app is free), no crash reporter |

Notes for the form:

- **Planning Center data is not collected by us.** It goes from Planning Center to the computer. The
  sign-in code and tokens pass through our server's memory for one request and are not stored
  (`index.ts` `pcoOauthExchange`). Answer nothing for them.
- **Third-party partners** (Apple asks about them): Cloudflare (hosting, carries Remote Access
  traffic), db-ip.com (column 1 only), GitHub (not in `mas`; no updater), Bible text providers. None
  gets data for its own use. State "No" to tracking and to sharing for advertising.
- **Optional disclosure does not apply.** Apple allows leaving out data that is collected only through an
  optional, infrequent feature the person clearly knows about, but only if it is not used for tracking
  and not shared in the ways Apple lists, among other conditions. Do not rely on it for the check-in
  (not optional, every 6 hours). For Remote Access / Bible / Send logs it might apply; this document
  does not use it. UNSURE, a choice for Hunter.
- **Data Not Collected** button: choose it only for path C above.

### Manifest (`PrivacyInfo.xcprivacy`, mas branch, not edited here)

Today it declares one collected type, `OtherDiagnosticData`, `Linked=false`, `Tracking=false`,
purpose AppFunctionality. To match column 1 it needs: `OtherDiagnosticData` **linked true**, plus
`DeviceID`, `CoarseLocation`, `OtherUserContent`, `ProductInteraction`, `OtherDataTypes` (all linked
true, tracking false, with the purposes above). To match column 2 only the first three of those that
remain. The file is in the PR for the mas branch (#438), so change it there.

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
3. Path A, B or C above, in particular whether the check-in should be opt-in.
4. The retention statement for ordinary installations (`CONFIRM-RETENTION-TODO` in the policy).
5. Export compliance and France.
6. Switch on GitHub Pages (from `main`, `/docs`) and check the three URLs.
