# Changelog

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
