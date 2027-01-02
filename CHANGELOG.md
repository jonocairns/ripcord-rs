# Changelog

## [0.8.0](https://github.com/jonocairns/ripcord-rs/compare/v0.7.0...v0.8.0) (2027-01-02)


### Features

* **desktop:** redesign screen sharing and show live connection stats ([#157](https://github.com/jonocairns/ripcord-rs/issues/157)) ([5d2b1bd](https://github.com/jonocairns/ripcord-rs/commit/5d2b1bdb9ae192b6a567f272921d21a1283e9b3f))


### Bug Fixes

* **windows:** keep GPUI selectors available in release tests ([#146](https://github.com/jonocairns/ripcord-rs/issues/146)) ([33a20e2](https://github.com/jonocairns/ripcord-rs/commit/33a20e208fd689d4f7ab769d765b82bc7ec573fb))

## [0.7.0](https://github.com/jonocairns/ripcord-rs/compare/v0.6.0...v0.7.0) (2027-01-02)


### Features

* **ios:** add a per-device Sound effects switch ([#145](https://github.com/jonocairns/ripcord-rs/issues/145)) ([9a901d3](https://github.com/jonocairns/ripcord-rs/commit/9a901d33877ccf819ccc05390d2e55abe163a50e))
* **ios:** show unread previews and voice rosters in Channels ([#141](https://github.com/jonocairns/ripcord-rs/issues/141)) ([59beeb4](https://github.com/jonocairns/ripcord-rs/commit/59beeb46b5f2c2310da2f38f3eb95a670898844a))


### Bug Fixes

* **desktop:** remove the duplicate unread marker ([#140](https://github.com/jonocairns/ripcord-rs/issues/140)) ([7c218ab](https://github.com/jonocairns/ripcord-rs/commit/7c218ab864828a0fef5b3dc3fe5faaabafccadfc))
* **ios:** use native microphone mute to keep voice cues from cutting out ([#143](https://github.com/jonocairns/ripcord-rs/issues/143)) ([c62397b](https://github.com/jonocairns/ripcord-rs/commit/c62397b0864eb2eaf2ed00a716077b62f6ce7ed6))

## [0.6.0](https://github.com/jonocairns/ripcord-rs/compare/v0.5.0...v0.6.0) (2027-01-01)


### Features

* **auth:** strengthen account security and simplify two-factor setup ([#136](https://github.com/jonocairns/ripcord-rs/issues/136)) ([c326415](https://github.com/jonocairns/ripcord-rs/commit/c3264156e761a9123a40f87f452150b399f99159))


### Bug Fixes

* **macos:** reserve filesystem space when building disk images ([485bf91](https://github.com/jonocairns/ripcord-rs/commit/485bf91a75c534f15060684db72da1bfcc32dc2e))
* **windows:** install Ripcord alongside the Electron app ([#135](https://github.com/jonocairns/ripcord-rs/issues/135)) ([3d15668](https://github.com/jonocairns/ripcord-rs/commit/3d1566856c6558d34ee54ec0af03a9f29c712b1b))

## [0.5.0](https://github.com/jonocairns/ripcord-rs/compare/v0.4.0...v0.5.0) (2026-12-31)


### Features

* **desktop:** unify settings and controls and keep narrow chat usable ([#128](https://github.com/jonocairns/ripcord-rs/issues/128)) ([04aa021](https://github.com/jonocairns/ripcord-rs/commit/04aa02181828bc02ff61a22c917a8b34a3038f1b))

## [0.4.0](https://github.com/jonocairns/ripcord-rs/compare/v0.3.0...v0.4.0) (2026-12-30)


### Features

* **desktop:** expand, save and copy chat images and clarify server settings ([#123](https://github.com/jonocairns/ripcord-rs/issues/123)) ([93638d8](https://github.com/jonocairns/ripcord-rs/commit/93638d853c779da58eb07965a2b63c43d5e098a0))
* **desktop:** preview screen shares and show live camera and screen self-view ([#122](https://github.com/jonocairns/ripcord-rs/issues/122)) ([716ad4e](https://github.com/jonocairns/ripcord-rs/commit/716ad4e7929711a23638c27fb86ebabbcc889226)), closes [#105](https://github.com/jonocairns/ripcord-rs/issues/105)
* **desktop:** redesign server settings and preview channel permissions ([#124](https://github.com/jonocairns/ripcord-rs/issues/124)) ([75e113a](https://github.com/jonocairns/ripcord-rs/commit/75e113a0033a267a5ac6f3b74e5968bc6c902687))


### Bug Fixes

* **accounts:** suggest public names and resolve username casing safely ([#121](https://github.com/jonocairns/ripcord-rs/issues/121)) ([7523758](https://github.com/jonocairns/ripcord-rs/commit/7523758242ab4bd9f7abcecaedb006f1aa76eb0b))
* **desktop:** keep microphone mute signals in publication order ([#97](https://github.com/jonocairns/ripcord-rs/issues/97)) ([51104a7](https://github.com/jonocairns/ripcord-rs/commit/51104a79bea19e3dd4d136e38aeaab61b5ee4da0))
* **desktop:** recover voice when chat returns before LiveKit ([#100](https://github.com/jonocairns/ripcord-rs/issues/100)) ([696f3be](https://github.com/jonocairns/ripcord-rs/commit/696f3be6f2cd092bb382ab435adac5317fd3a864))
* hide categories with no usable channels in member navigation ([#120](https://github.com/jonocairns/ripcord-rs/issues/120)) ([85c4207](https://github.com/jonocairns/ripcord-rs/commit/85c42074c4a56243557ee407dfed3c281ba939a9)), closes [#102](https://github.com/jonocairns/ripcord-rs/issues/102)
* **ios:** keep mute and deafen sounds in the call audio session ([#125](https://github.com/jonocairns/ripcord-rs/issues/125)) ([8377736](https://github.com/jonocairns/ripcord-rs/commit/8377736c2d654384a148adeecd374c5aa6081bb2))
* **ios:** move channel and conversation titles with their pages ([#119](https://github.com/jonocairns/ripcord-rs/issues/119)) ([1cd1626](https://github.com/jonocairns/ripcord-rs/commit/1cd1626e752de6b8d2f3acbb5a49945ba1ed50dd))
* **ios:** recover missed voice disconnects and seat renewals ([#95](https://github.com/jonocairns/ripcord-rs/issues/95)) ([d704b60](https://github.com/jonocairns/ripcord-rs/commit/d704b60030403ce018a1cb749adadf320c88d4dc))
* **ios:** recover voice when chat returns before LiveKit ([#99](https://github.com/jonocairns/ripcord-rs/issues/99)) ([9f63d6c](https://github.com/jonocairns/ripcord-rs/commit/9f63d6cdd48a7264cef2eeeb00c4d64de93c879d))
* recover desktop voice after losing a media room ([#96](https://github.com/jonocairns/ripcord-rs/issues/96)) ([bdea040](https://github.com/jonocairns/ripcord-rs/commit/bdea040161d3fb9bc4fff37fdc7be8920fdab41f))
* **voice:** restrict mute updates to the active connection ([#126](https://github.com/jonocairns/ripcord-rs/issues/126)) ([cad996c](https://github.com/jonocairns/ripcord-rs/commit/cad996c3d5446470f02d91c37559356b93732329))

## [0.3.0](https://github.com/jonocairns/ripcord-rs/compare/v0.2.0...v0.3.0) (2026-12-28)


### Features

* add a Windows installer and verified desktop updates ([#92](https://github.com/jonocairns/ripcord-rs/issues/92)) ([21744e5](https://github.com/jonocairns/ripcord-rs/commit/21744e59d836559a4b1f1849c3a2526156f87887))
* add iOS push notifications and per-device preferences ([#91](https://github.com/jonocairns/ripcord-rs/issues/91)) ([21d36f9](https://github.com/jonocairns/ripcord-rs/commit/21d36f901ffb87e4a205c8103dab2ab9c8f711d4))
* apply channel bitrate and DTX to the desktop microphone ([#88](https://github.com/jonocairns/ripcord-rs/issues/88)) ([f8215bc](https://github.com/jonocairns/ripcord-rs/commit/f8215bc434f0cab6346f91698bd631abb2440767))
* keep Windows video pop-outs on top ([#81](https://github.com/jonocairns/ripcord-rs/issues/81)) ([477624a](https://github.com/jonocairns/ripcord-rs/commit/477624abf1ba19c6b88199ed5f89d743195fd67f))
* manage storage quotas and safely handle attachment overflow ([#89](https://github.com/jonocairns/ripcord-rs/issues/89)) ([4912372](https://github.com/jonocairns/ripcord-rs/commit/4912372033002f319dfb4d93b8dd4df8279c0b1e))
* mirror only your own desktop camera preview ([#87](https://github.com/jonocairns/ripcord-rs/issues/87)) ([d0006c9](https://github.com/jonocairns/ripcord-rs/commit/d0006c982d40c1c65d5dbe1011c105170a41e73c))
* remove individual attachments from your desktop channel messages ([#85](https://github.com/jonocairns/ripcord-rs/issues/85)) ([5c20c01](https://github.com/jonocairns/ripcord-rs/commit/5c20c01bcf6fbfe0cd466ea9291dcceda5eebf1a))
* report desktop idle after five minutes without system input ([#86](https://github.com/jonocairns/ripcord-rs/issues/86)) ([bc05b2b](https://github.com/jonocairns/ripcord-rs/commit/bc05b2b34a48d88770ce9c6ee9f2ee11eb325823))
* zoom and pan shared screens on desktop ([#84](https://github.com/jonocairns/ripcord-rs/issues/84)) ([dc7b369](https://github.com/jonocairns/ripcord-rs/commit/dc7b3699800868df54fcd7e7f8dcb7a14aca171c))


### Bug Fixes

* end Windows screen sharing when the shared window closes ([#79](https://github.com/jonocairns/ripcord-rs/issues/79)) ([7b89cca](https://github.com/jonocairns/ripcord-rs/commit/7b89cca465eadd38242be75c84ac43ff3b0c6833))
* float Jump to latest over iOS chat history ([#83](https://github.com/jonocairns/ripcord-rs/issues/83)) ([4a2ef62](https://github.com/jonocairns/ripcord-rs/commit/4a2ef628519563a4de8cb9391e0b2282af242c47))
* keep Back in place when swiping out of iOS chat ([#82](https://github.com/jonocairns/ripcord-rs/issues/82)) ([511d567](https://github.com/jonocairns/ripcord-rs/commit/511d56780286490777faa3d0497830eff6b938a2))
* keep Windows screen shares running through fullscreen changes ([#78](https://github.com/jonocairns/ripcord-rs/issues/78)) ([d887a0e](https://github.com/jonocairns/ripcord-rs/commit/d887a0e58fe282c7f3e49f7fbb26b42b7d014a07))

## 0.2.0 (2026-12-26)


### Features

* choose desktop screen share quality and test mic processing ([#69](https://github.com/jonocairns/ripcord-rs/issues/69)) ([75f675f](https://github.com/jonocairns/ripcord-rs/commit/75f675fb50549d5c5c111e86bab19aaec09609d5))
* choose share audio and watch multiple desktop videos ([#67](https://github.com/jonocairns/ripcord-rs/issues/67)) ([0da4291](https://github.com/jonocairns/ripcord-rs/commit/0da4291dcbc1461f352a55c933af3ef7c1d6c5f4))
* hardware-encode Windows screen shares with same-track H.264 fallback ([#71](https://github.com/jonocairns/ripcord-rs/issues/71)) ([2b2e169](https://github.com/jonocairns/ripcord-rs/commit/2b2e169a597b25953c146a5c85c9bb29c7486d5d))
* mix desktop voices, streams and master output ([#61](https://github.com/jonocairns/ripcord-rs/issues/61)) ([1e0e682](https://github.com/jonocairns/ripcord-rs/commit/1e0e6821908d3e400caef7626b495720d3f16171))
* share video, choose audio output and receive voice alerts on iOS ([#70](https://github.com/jonocairns/ripcord-rs/issues/70)) ([8abb846](https://github.com/jonocairns/ripcord-rs/commit/8abb8469ced0b0a3d86b0cb8a694829c4a5b30d7))
* trace client and API interactions with OpenTelemetry ([#60](https://github.com/jonocairns/ripcord-rs/issues/60)) ([ef386a6](https://github.com/jonocairns/ripcord-rs/commit/ef386a65cb40698e2278788b24178cd690b4eebf))


### Bug Fixes

* harden voice controls, camera preview and iOS call recovery ([#66](https://github.com/jonocairns/ripcord-rs/issues/66)) ([2b95418](https://github.com/jonocairns/ripcord-rs/commit/2b95418bd610a48e804b35d5daaf47ff6d71667b))
