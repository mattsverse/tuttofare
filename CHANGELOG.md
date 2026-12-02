# Changelog

## [0.3.0](https://github.com/mattsverse/tuttofare/compare/v0.2.0...v0.3.0) (2026-12-02)


### Features

* **agents:** ask several questions in one ask_user call, and let sub-agents ask ([087d277](https://github.com/mattsverse/tuttofare/commit/087d2772b3d1b967f110e6435208b0cd2f0c5ed9))
* **agents:** give each agent long-term memories in its own SQLite file ([c8295fe](https://github.com/mattsverse/tuttofare/commit/c8295fee8ebb648b57549f1bcd5ffe9dc55fae83))
* **agents:** serve each conversation as a durable stream ([7d062e0](https://github.com/mattsverse/tuttofare/commit/7d062e0c1eed082e1d615029b397c39500ec47aa))
* **agents:** serve each space's agent statuses as a durable stream ([802784b](https://github.com/mattsverse/tuttofare/commit/802784b8b8e6525f7b436f7cd2a970ed1bd73f2d))
* **agents:** sub-agents on a separate computer ([b0d5ac1](https://github.com/mattsverse/tuttofare/commit/b0d5ac14f6f5d6d93b3231f07b48366875283b2d))
* **auth:** sign in with passkeys ([a352012](https://github.com/mattsverse/tuttofare/commit/a352012390c5b9499c087ef84b7669b5238420fc))
* **web:** a space home that shows one thing needing you at a time ([33e962d](https://github.com/mattsverse/tuttofare/commit/33e962dfbfdeb981f18d96884ee82e1cdd5c297f))
* **web:** group the sidebar's agents by state, with their sub-agents ([d54beeb](https://github.com/mattsverse/tuttofare/commit/d54beebc80d14e238e23e4c2a1b2132c9bd14335))
* **web:** put every setting on one searchable page ([66e3567](https://github.com/mattsverse/tuttofare/commit/66e356724bbc2f297043fe6275edd8884dc42a9d))


### Bug Fixes

* **release:** bump the server version in Cargo.lock and openapi.json ([0b7ce27](https://github.com/mattsverse/tuttofare/commit/0b7ce27e4b2a0a75246295623e286f02e9e652b4))


### Performance Improvements

* **web:** compile the web app with the React Compiler ([d582311](https://github.com/mattsverse/tuttofare/commit/d582311435db90449756780d2472ee1634f0beed))
* **web:** keep finished chat items as they are while a reply streams ([24eca3e](https://github.com/mattsverse/tuttofare/commit/24eca3e63f596c3c8c0919acc38fdc8033d09d86))

## [0.2.0](https://github.com/mattsverse/tuttofare/compare/v0.1.0...v0.2.0) (2026-11-30)


### Features

* **agents:** typed ask_user questions (confirm, choice, multi-choice, text) ([51a152c](https://github.com/mattsverse/tuttofare/commit/51a152cec672815b726369dd79e0d176078d62aa))
* ask an owner before saving agents' trigger changes ([efb448d](https://github.com/mattsverse/tuttofare/commit/efb448d8e80b004fcae9d1319a9f13cc434310e8))
* let people choose the model of an agent's sub-agents ([47db303](https://github.com/mattsverse/tuttofare/commit/47db303f1974179447cad339fd76ac9e71b12a03))

## 0.1.0 (2026-11-29)


### Features

* initial commit ([aeb3fd9](https://github.com/mattsverse/tuttofare/commit/aeb3fd950363a45fb42940395478d6bee9a8b643))
