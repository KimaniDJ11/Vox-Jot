# Vox Jot open-source launch kit

This package is prepared for publication only after the repository is public,
the release-asset audit is clean, and the official download path passes the
distribution gate.

## Core positioning

**One-line promise:** Press a shortcut, speak naturally, and put locally
transcribed text where your cursor already is.

**Proof points:**

- Free, open-source MIT source
- Signed and notarized Apple Silicon app
- Core transcription runs locally by default
- No account or checkout required
- Optional paid support funds continued development; it does not unlock a
  different build

## Visual asset inventory

Use the current privacy-safe product images already published in the Irie
Dinamik website source:

- `site/assets/apps/screens/voxjot/main-view-dark.jpg`
- `site/assets/apps/screens/voxjot/new-dictation-modes-dark.jpg`
- `site/assets/apps/screens/voxjot/new-model-hub-dark.jpg`
- `site/assets/apps/screens/voxjot/new-listen-studio-dark.jpg`
- `site/assets/apps/screens/voxjot/new-voice-cloning-dark.jpg`
- `site/assets/apps/screens/voxjot/voxjot-home-x-card-20260607-1738.jpg`

Do not record or publish the maintainer's real History view. It contains genuine
dictations and is not a launch asset.

## 45-second real-product demo

Record the installed notarized build, not a mock or development window. Use a
new blank TextEdit document and temporarily hide notifications.

| Time   | Picture                                              | Caption/narration                                                                                       |
| ------ | ---------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| 0–4s   | Blank TextEdit document, cursor visible              | “Vox Jot is free, open-source dictation for Mac.”                                                       |
| 4–9s   | Hold the configured dictation shortcut               | “Hold one shortcut and speak naturally.”                                                                |
| 9–18s  | Speak the neutral demo sentence                      | “This sentence was transcribed locally and placed exactly where my cursor was.”                         |
| 18–24s | Release shortcut; text appears                       | “No copy and paste. No account. Core transcription stays on this Mac.”                                  |
| 24–32s | Briefly show Dictation Modes                         | “Modes can adapt tone and output for different apps.”                                                   |
| 32–38s | Briefly show Model Hub                               | “Optional models are installed only when you choose them.”                                              |
| 38–45s | End card with product URL, source, and Download free | “Download the signed build free, inspect the source, and support development if it earns your support.” |

Demo sentence:

> This sentence was transcribed locally and placed exactly where my cursor was.

Export:

- 1920×1080 MP4, H.264, 30 fps
- Captions burned in and a separate WebVTT file
- Silent-safe: every claim must be understandable without audio
- No desktop icons, notification banners, real history, private documents,
  account names, paths, email addresses, or API/provider settings visible

Completion proof requires watching the final export from start to finish and
confirming the output came from the installed notarized app.

## GitHub launch announcement

### Title

Vox Jot is now open source: local-first dictation for macOS

### Body

Vox Jot turns a keyboard shortcut and your voice into text at the current
cursor. The core path runs locally by default on Apple Silicon Macs.

Today the source is public under the MIT license, and the signed/notarized Mac
build is a free direct download—no account and no checkout required.

I originally tried pay-what-you-want distribution through Gumroad. It produced
four free checkouts, no paid sales, and too little real usage feedback. Opening
the project is a deliberate reset: reduce friction, make the implementation
inspectable, and learn from actual users and contributors.

The first thing I need is not stars. It is evidence from people who try the
core loop: does shortcut → speech → text work reliably in the Mac apps where
you write?

Please report reproducible issues using the issue form. Never attach private
audio or transcripts unless you intentionally choose to share them.

- Product and free download: `https://www.iriedinamik.org/voxjot/`
- Source: `https://github.com/KimaniDJ11/Vox-Jot`
- Support: `https://www.iriedinamik.org/voxjot/support/`

Optional Gumroad contributions fund signing, hosting, and continued work but do
not unlock a different app build.

## Reddit launch

### Destination preflight

Do not paste the same announcement into multiple communities. Before posting,
open the destination's current rules while signed in and verify that the account
is eligible.

- **r/MacApps:** preferred Mac-app destination. The current community guidance
  requires at least 10 r/MacApps karma, limits self-promotion to one app post per
  developer per 30 days, requires an `[OS]` title prefix for open-source apps,
  and asks developer posts to cover Problem, Compare, Pricing + link, Changelog
  or roadmap, and an AI-development disclosure.
- **r/macOS:** use only during its current Saturday developer window and only if
  the live rules allow this non-App-Store direct-download app. Recheck the UTC
  window immediately before posting.
- **r/opensource:** do not use as the first launch destination. Its automated
  eligibility filters may remove self-promotion from accounts without enough
  established community participation.

If the account is ineligible, do not evade the rule or ask others to repost.
Participate normally and use GitHub Discussions, Show HN, Product Hunt, and the
maintainer's own social accounts instead.

### Title

`[OS] Vox Jot — local-first shortcut-to-text dictation for Apple Silicon Macs`

### Body

**Problem:** I wanted dictation to work in the Mac app where I am already
writing: hold one shortcut, speak, and place the transcript at the current
cursor.

**Compare:** MacWhisper and Superwhisper address the same broad workflow. Vox
Jot is specifically positioned as an MIT-licensed project with a free signed
build and a core shortcut → local transcription → current-cursor path.

My first launch used a pay-what-you-want Gumroad page. The honest result was
four free checkouts, zero paid purchases, and almost no evidence of real use. I
decided the checkout was adding friction before the product had earned trust.

**Pricing + link:** Free and open source. The signed/notarized Apple Silicon
build is a direct download with no account. Optional Gumroad contributions do
not unlock a different build.

Product/download:
`https://www.iriedinamik.org/voxjot/?utm_source=reddit&utm_medium=community&utm_campaign=oss_launch`

Source: `https://github.com/KimaniDJ11/Vox-Jot`

**Roadmap/changelog:**
`https://github.com/KimaniDJ11/Vox-Jot/blob/main/ROADMAP.md` and the public commit
history.

**AI disclosure — [Human Validated]:** AI coding tools assisted development.
The maintainer reviewed the public-source changes and the release passed the
repository's build, lint, frontend, Rust, security, license, model-compliance,
signing, notarization, Gatekeeper, download, and updater checks before launch.

I am looking for concrete feedback on setup, permission prompts, shortcut
reliability, and stop-to-text speed. If you try it, please do not post private
recordings or transcripts in an issue.

## Show HN package

Link the submission to the public source repository, not to Gumroad or a
fundraising page. The README gives HN readers a no-account path to inspect the
source and download the signed build.

### Title

Show HN: Vox Jot – local-first, open-source dictation for macOS

### Submission URL

`https://github.com/KimaniDJ11/Vox-Jot`

### First comment

I built Vox Jot because I wanted one reliable loop on my Mac: hold a shortcut,
speak naturally, and place the local transcript where the cursor already is.

The first release went through a pay-what-you-want Gumroad page and produced
four free checkouts, no paid sales, and almost no evidence of real use. I
removed that barrier, published the source under MIT, and made the signed and
notarized Apple Silicon build a direct free download.

The implementation is Tauri, Rust, and React. Normal dictation runs locally by
default. Optional cloud-backed features remain separately configured and are
not required for the core shortcut-to-text path.

I would especially value reproducible feedback about macOS permission setup,
shortcut conflicts, and the latency from releasing the key to seeing text. The
issue templates ask people not to attach private audio or transcripts.

## LinkedIn post

I am relaunching Vox Jot as an open-source product.

Vox Jot is local-first dictation for Apple Silicon Macs: hold a shortcut,
speak, and place text where your cursor already is.

The first pay-what-you-want launch did not gain traction—four free checkouts,
zero paid sales, and not enough usage feedback. Instead of pretending otherwise,
I removed the checkout from the core path.

The source is now MIT licensed. The signed and notarized Mac build is free to
download with no account. Optional support helps fund development but does not
unlock a separate edition.

My next milestone is ten people completing a real dictation and telling me
where setup or reliability breaks.

`https://www.iriedinamik.org/voxjot/?utm_source=linkedin`

## X launch thread

1. Vox Jot is now open source: local-first Mac dictation that puts speech where
   your cursor already is. Free signed build, no account, MIT source. 🧵
2. Honest backstory: the Gumroad launch produced 4 free checkouts, 0 paid sales,
   and almost no proof of real use. The checkout was friction before trust.
3. Core dictation runs locally by default on Apple Silicon. Optional cloud tools
   run only when configured.
4. What I need now: 10 people to complete a real shortcut → speech → text flow
   and report where setup or reliability breaks.
5. Download: `https://www.iriedinamik.org/voxjot/?utm_source=x` Source:
   `https://github.com/KimaniDJ11/Vox-Jot`

## Product Hunt package

**Tagline:** Local-first Mac dictation, now free and open source

**Short description:** Hold a shortcut, speak naturally, and place locally
transcribed text where your cursor is. Free signed Apple Silicon app; no account
or checkout.

**Maker comment:**

I built Vox Jot because dictation should work in the app where you are already
writing. The first paid launch did not gain traction, so I removed the checkout
from the core experience and opened the source under MIT. I am especially
looking for feedback on macOS permissions, shortcut reliability, and the time
from releasing the key to seeing text. Audio and transcripts stay local by
default, and anonymous usage metrics are separate, explicit opt-in settings.

Launch URL:
`https://www.iriedinamik.org/voxjot/?utm_source=producthunt&utm_medium=launch&utm_campaign=oss_launch`

### Submission checklist

- Post from a completed personal Product Hunt account and add the maintainer as
  a Maker; a company account cannot submit the launch.
- Use the product website as the primary URL and select the **Free** pricing
  tag. Gumroad support is optional and does not change the app build.
- Upload at least two privacy-safe 1270×760 gallery images and a square 240×240
  thumbnail.
- Add the authentic product video only after it is uploaded to YouTube with a
  full, non-private URL. Do not substitute a mock recording.
- Create a draft first. Review every public field and tracking URL, then choose
  a launch date; Product Hunt launch days begin at 12:01 AM Pacific.
- Do not ask for coordinated upvotes. Invite product feedback and remain
  available to answer questions during the launch day.

## First-week operating cadence

### Daily

- Read new issues and Discussions; reproduce before labeling a defect fixed.
- Query aggregate website events by day, event, and channel.
- Check R2 installer transfer metrics, Gumroad support sales, GitHub traffic,
  stars, forks, clones, and opt-in first-party usage-event counts.
- Respond to blocked setup reports within one business day.
- Never infer an install from a click or an active user from a download.

### Milestones

| Funnel stage       | First proof target                                                                        |
| ------------------ | ----------------------------------------------------------------------------------------- |
| Product interest   | 100 real product-page views                                                               |
| Download intent    | 20 download clicks                                                                        |
| Installer transfer | 10 completed R2 DMG transfers                                                             |
| Activation         | 10 opt-in `first_dictation_success` events or 10 independently confirmed successful users |
| Week-one retention | First opt-in `retained_week_1` event or independently confirmed returning user            |
| Community          | 5 substantive issues/discussions from non-maintainers                                     |
| Support revenue    | First voluntary paid Gumroad contribution                                                 |

These are learning thresholds, not vanity-score promises. Revisit the product
or positioning if page views arrive but download intent stays below 10%, and
prioritize setup/reliability if downloads do not become successful dictations.
