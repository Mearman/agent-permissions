## [7.2.1](https://github.com/ExaDev/agent-permissions/compare/v7.2.0...v7.2.1) (2026-12-17)

### Documentation

* rename README title to Agent Permission Policy ([304dda8](https://github.com/ExaDev/agent-permissions/commit/304dda85da59e30de3e350465e56ba673efab8db))

### Build

* **deps:** bump serde_json from 1.0.154 to 1.0.157 in /rust ([d520004](https://github.com/ExaDev/agent-permissions/commit/d5200047a9fa44ab7044f03a6bf5dd7f3065c6d5))

## [7.2.0](https://github.com/ExaDev/agent-permissions/compare/v7.1.3...v7.2.0) (2026-12-16)

### Features

* **rust:** add agent-perms-core taxonomy scaffold and trilean 3.9 integration ([9f211ef](https://github.com/ExaDev/agent-permissions/commit/9f211ef00275fcbaa6ae34fbabecf624e89d8760))

## [7.1.3](https://github.com/ExaDev/agent-permissions/compare/v7.1.2...v7.1.3) (2026-12-16)

### Bug Fixes

* unify canonical schema URL on raw.githubusercontent.com ([c2fcaac](https://github.com/ExaDev/agent-permissions/commit/c2fcaac4dc2534300e324dc2de274d57f97e63c4))

## [7.1.2](https://github.com/ExaDev/agent-permissions/compare/v7.1.1...v7.1.2) (2026-12-16)

### Bug Fixes

* **deps:** raise cross-spawn above the Windows injection advisories ([bccf313](https://github.com/ExaDev/agent-permissions/commit/bccf313384c2ef4b1fc4c60564b65af5f9df1609))

### Build

* **deps:** bump rust-toolchain from 1.100.0 to 1.100.1 in /rust ([515e48a](https://github.com/ExaDev/agent-permissions/commit/515e48a36d06bafa4023cdd71812104523ded36e))
* **deps:** bump trilean from 1.7.0 to 1.13.0 ([c84d990](https://github.com/ExaDev/agent-permissions/commit/c84d990dde4e9f1e09224e972ceb14efcfff4edb))

### CI

* **deps:** bump taiki-e/install-action from 2.90.4 to 2.90.5 ([8ba0326](https://github.com/ExaDev/agent-permissions/commit/8ba032605bb98e3826917de1072147b5af81181f))
* **deps:** bump taiki-e/install-action from 2.90.5 to 2.90.8 ([6ec260a](https://github.com/ExaDev/agent-permissions/commit/6ec260a2e86496acaacdb3f9267ec9dda083aac2))

## [7.1.1](https://github.com/ExaDev/agent-permissions/compare/v7.1.0...v7.1.1) (2026-11-14)

### Bug Fixes

* **evaluate:** drop a credential from every place a remote carries one, and keep local paths ([4b22a91](https://github.com/ExaDev/agent-permissions/commit/4b22a9163ab3ebbdf24a2396d299950ba45db952))
* **evaluate:** read a remote as the one repository it names, or as unknown ([bd25164](https://github.com/ExaDev/agent-permissions/commit/bd25164120558dc03e4cbee5e02842af1f79f3eb))
* **evaluate:** read a remote's host, path and surroundings in one canonical spelling ([2a863e0](https://github.com/ExaDev/agent-permissions/commit/2a863e0c764b574cc9789fccc9743af7fd978fcc))
* **evaluate:** read the three spellings of one host path as one string ([0724be3](https://github.com/ExaDev/agent-permissions/commit/0724be31768d844ffe7e43d07fd20908806a013a))
* **evaluate:** treat a remote it cannot interpret as unknown in when.remote ([6fd05dd](https://github.com/ExaDev/agent-permissions/commit/6fd05dd5f5a3ca2237d62737ebd9bc609b246e28))

### Tests

* add corpus cases for the remote normaliser and for an unknown remote at evaluate level ([883b1e3](https://github.com/ExaDev/agent-permissions/commit/883b1e319d55a2163f92e55df0d41bebea2d93f7))
* record the single-host path spelling, whitespace on local paths and the by-design reads ([dc75618](https://github.com/ExaDev/agent-permissions/commit/dc75618414ca95927803856823a9cf00b4aa6225))

## [7.1.0](https://github.com/ExaDev/agent-permissions/compare/v7.0.1...v7.1.0) (2026-11-14)

### Features

* **schema:** implement pattern and propertyNames in the rust validator ([4d96e8b](https://github.com/ExaDev/agent-permissions/commit/4d96e8bffdcf5922370a00c62231a0af1c12732e))
* **sync:** let a library caller inject the call that reads a config file ([991bb22](https://github.com/ExaDev/agent-permissions/commit/991bb2278fd08ad2323da093fd68a9c2ce2f6173))

### Bug Fixes

* assert the safety property of every CLI refusal case, not only its exit code ([24d5cb6](https://github.com/ExaDev/agent-permissions/commit/24d5cb6276008dc6212f2412c92119b8a794f25c))
* close three loader disagreements, and describe deny.toml's rules as they are now ([9fd4541](https://github.com/ExaDev/agent-permissions/commit/9fd45414969a8054170190593dfded0e14a0083d))
* **loader:** do not repeat the file path in a load failure message ([8bb8ab6](https://github.com/ExaDev/agent-permissions/commit/8bb8ab6ec3ecaa5d9301e738ce8cf4e6a524e404))
* **remote:** drop the query and fragment of a remote with its credentials ([0768f03](https://github.com/ExaDev/agent-permissions/commit/0768f03a8c4947196a939cebdea4821087a4f4da))
* **remote:** refuse every remaining credential-bearing remote form ([88a34f0](https://github.com/ExaDev/agent-permissions/commit/88a34f081a8c7606ae64eb648caa017abfb15125))
* **runner:** refuse an unrecognised value encoding and bound the mcp wait ([b62af75](https://github.com/ExaDev/agent-permissions/commit/b62af753b5c1d18f84260bb9e4aa69a9a362e766))

### Reverts

* **loader:** keep the load failure text as it is on main ([a665ca7](https://github.com/ExaDev/agent-permissions/commit/a665ca790306f3d65cdac47c89f41dd77e5f5514))
* **remote:** keep the remote normaliser's behaviour as it is on main ([e9af21d](https://github.com/ExaDev/agent-permissions/commit/e9af21dae48497acd13a9a3a26f1b5dbb4f476fd))
* **sync:** remove the readFile option of sync and readIfPresent ([06d5748](https://github.com/ExaDev/agent-permissions/commit/06d5748a0f1aef38a60bc47ae3bc8e85386924fb))

### Documentation

* describe the conformance corpus in CONTRIBUTING and leave the published README as it is ([feccb70](https://github.com/ExaDev/agent-permissions/commit/feccb7012da06f7946bdfade29ab0b831c9dad57))

### Styles

* format the corpus loader the way the repository formats JavaScript ([2c678f8](https://github.com/ExaDev/agent-permissions/commit/2c678f8f8263d94f76711f3eb553abed6d146ad8))

### Tests

* add the conformance corpus format, its shared runner and the harnesses that check it ([ee780c6](https://github.com/ExaDev/agent-permissions/commit/ee780c65fb85817d66d910e77945d355ba867fcd))
* add the corpus checks the remaining tests need ([6228508](https://github.com/ExaDev/agent-permissions/commit/6228508dcde556c3547dfecefbeec688c34f9aee))
* add the steps, layered, prompt, mcp and watch kinds and prove each validator keyword ([c6d828d](https://github.com/ExaDev/agent-permissions/commit/c6d828dc435ef4688c3baabf13d1c20423a5397a))
* align the corpus loaders on dollar keys and allow only encodings a case uses ([f07a9ed](https://github.com/ExaDev/agent-permissions/commit/f07a9ed10805ce8389cf99aaf8bcf70c3d48a4c9))
* **cli:** fail a refusal case when any new file appears beside the refused one ([6ecaa15](https://github.com/ExaDev/agent-permissions/commit/6ecaa15acd8ea2882d5964d30465d056698034cb))
* count the tests the corpus loop actually queues, not only parsed cases ([9aa1527](https://github.com/ExaDev/agent-permissions/commit/9aa1527dd2317c09ce1d88979f3520951df58e28))
* extract the evaluator, codec, schema, replay and confine tests into the corpus ([772ee93](https://github.com/ExaDev/agent-permissions/commit/772ee93f9a2a1ba7256b9bc4e065ae20121669e8))
* extract the layered loading, ceiling, provenance and compile tests into layered cases ([4c58291](https://github.com/ExaDev/agent-permissions/commit/4c58291998f7165964d2015e9e2ee022436e2f1d))
* extract the MCP server tests into line-delimited JSON-RPC exchanges ([e0d9d58](https://github.com/ExaDev/agent-permissions/commit/e0d9d582af734ddcea1992e0e3e98746e6d0932f))
* extract the permission-prompt tests into prompt cases ([158c9d0](https://github.com/ExaDev/agent-permissions/commit/158c9d0e882848f399b60984ab7a92863fd37033))
* extract the policy watch tests into scripted watch cases ([828e606](https://github.com/ExaDev/agent-permissions/commit/828e6067673b21adee74bb43e705b4609ef77c55))
* extract the remaining sync, codec, CLI and file-format tests, with standard error and seams ([a46bbf4](https://github.com/ExaDev/agent-permissions/commit/a46bbf4a313e9ea87928c79e4e48f88df4532fa0))
* extract the sync, loader, native-file and CLI tests into the corpus over file trees ([a3bbf81](https://github.com/ExaDev/agent-permissions/commit/a3bbf81529a7e2a04bf2626c1ae67483c89f9cda))
* leave message text out of corpus cases whose tests did not assert it ([ced796a](https://github.com/ExaDev/agent-permissions/commit/ced796a885cdd9a7cef94533be77a797c8412a6c))
* list the tests kept in TypeScript with their reasons and check the list both ways ([8daaf84](https://github.com/ExaDev/agent-permissions/commit/8daaf846efea2ef9b860eba8228df616f0e7be01))
* pin the single file name in a load failure with corpus cases ([4ead702](https://github.com/ExaDev/agent-permissions/commit/4ead702f53f91e504fd77542dc4ca6b4621e1fb9))
* produce read faults and refuse root in the conformance runner ([329122d](https://github.com/ExaDev/agent-permissions/commit/329122daeac0bd4bfa9fe815316be1d9648836f9))
* record every call of the codec alias round-trip tests in the corpus ([87eccee](https://github.com/ExaDev/agent-permissions/commit/87ecceef0052e11a4c2a5d061f1f127650c5057c))
* record the bash version and platform the shell differential lines were recorded on ([1a066cb](https://github.com/ExaDev/agent-permissions/commit/1a066cb3a470dcb580346e75088aa552ec86e0a5))
* refuse an unrecognised value encoding in both corpus loaders ([b195915](https://github.com/ExaDev/agent-permissions/commit/b195915445efa6fe552c5bc3fd39d9a99ce58e3f))
* remove duplicate cases and pin the exact rule a refusal echoes back ([79553d6](https://github.com/ExaDev/agent-permissions/commit/79553d64cce6a98e01f8738dd0341d7da01aeb4f))
* require a cli refusal case to assert files written or none ([1e5aa1f](https://github.com/ExaDev/agent-permissions/commit/1e5aa1f7f0501439e394391f10b7a1ec57004043))
* restore the message and reason text review found missing ([4f3f45b](https://github.com/ExaDev/agent-permissions/commit/4f3f45b622039f4c2f904e1e3017ddca2b848db4))
* stop pinning an OpenCode encoding that looks like a defect, and explain the Kiro anchors ([f7136f1](https://github.com/ExaDev/agent-permissions/commit/f7136f119625578bd895a1e0c9be041005379c8a))

### Build

* add the Rust workspace, its cargo-deny allowlist and the jobs that check them ([f4a9402](https://github.com/ExaDev/agent-permissions/commit/f4a9402188c562d157425f144b60491c0987913c))
* allow the remote scope in commit messages ([d33c735](https://github.com/ExaDev/agent-permissions/commit/d33c7355fd55f4c9d79d1881b7449da113c62936))
* allow the runner scope in commit messages ([49b118c](https://github.com/ExaDev/agent-permissions/commit/49b118cd00085b1b130d5251858b0aaec3cdb4a6))
* allow the rust scope in commit messages ([15ef0cf](https://github.com/ExaDev/agent-permissions/commit/15ef0cf27068eee34aadf190d1c92b927bfbc013))
* **rust:** enable float_roundtrip so parsing agrees at the boundary ([b78d8ec](https://github.com/ExaDev/agent-permissions/commit/b78d8ec184c5236298d002722c0dcc0027e3fc85))
* **rust:** run every check on the pinned toolchain with no host compiler wrapper ([8a46c81](https://github.com/ExaDev/agent-permissions/commit/8a46c81bce1791b5d461f49a5706e2961f0e382e))
* **rust:** state the one feature serde_json needs ([4e87938](https://github.com/ExaDev/agent-permissions/commit/4e87938269b96a61198f8c93b3d1d3908a4f96f2))

## [7.0.1](https://github.com/ExaDev/agent-permissions/compare/v7.0.0...v7.0.1) (2026-11-14)

### Bug Fixes

* **loader:** name the file once in a load failure ([55b9a7d](https://github.com/ExaDev/agent-permissions/commit/55b9a7de7c10333759ded96664d243847f6f7a6f))

## [7.0.0](https://github.com/ExaDev/agent-permissions/compare/v6.6.6...v7.0.0) (2026-11-14)

### ⚠ BREAKING CHANGES

* sync() rejects with SyncRefusedError or SyncWriteError instead of resolving when a
target cannot be read, decoded or written, so a caller needs a try/catch, and the sync command
exits 1 on such a refusal and when the prompt is declined. SyncResult gains a required aborted
field. convert --output and confine --output no longer overwrite an existing policy or agent config
file, Oh My Pi's included, which convert --to omp used to edit in place: they refuse it, naming
the file, and write only files that do not exist yet.

### Bug Fixes

* edit the canonical file in place instead of rewriting it from the merge ([8ff21d4](https://github.com/ExaDev/agent-permissions/commit/8ff21d41a07bb8f200627776b7b7777d7f1f8b2a))
* keep a file's bytes, mode and links when sync replaces it or backs it up ([966ed42](https://github.com/ExaDev/agent-permissions/commit/966ed42f18ea54379e290376d2ab9a1f3947ab80))
* keep a native config's other settings when sync writes permissions ([fbe805c](https://github.com/ExaDev/agent-permissions/commit/fbe805c29ad56ded36fe1467c454bdd488dddeb3)), closes [#158](https://github.com/ExaDev/agent-permissions/issues/158)
* leave OpenCode keys the codec cannot round-trip, and stop for an unusable canonical file ([9dbf7a6](https://github.com/ExaDev/agent-permissions/commit/9dbf7a6b4c163f2fa9be3be15aab06eb65254465))
* make convert and confine create files and refuse to overwrite an existing one ([2e46343](https://github.com/ExaDev/agent-permissions/commit/2e4634353b8e842dc07f8a7cf154c9fb8c7b044a))
* merge confine and convert output into an existing canonical file ([eaa18c1](https://github.com/ExaDev/agent-permissions/commit/eaa18c163519b759ee09eb4ef52f152569309600))
* merge convert and confine output into an agent's native config ([54ca58d](https://github.com/ExaDev/agent-permissions/commit/54ca58db50a775c292ddcd36ad42de48b95baf30))
* merge convert output into every agent's config file and refuse the wrong agent's ([5eb1095](https://github.com/ExaDev/agent-permissions/commit/5eb1095055640d2f65692222cc5c8505febb52be))
* read an empty config file as a file with no settings ([2d92155](https://github.com/ExaDev/agent-permissions/commit/2d92155ef38ba407bc93aeb53acb9ef69cbda9b6))
* refuse a duplicated modelled path whether or not its value changes, naming each position ([aed758e](https://github.com/ExaDev/agent-permissions/commit/aed758ed258b5e7a37bf03031de4f554df7c58dc))
* refuse an existing Oh My Pi config in convert and confine too ([2710bdf](https://github.com/ExaDev/agent-permissions/commit/2710bdf5207a78c6bfe67874566587f65b9f67a2))
* refuse to edit a path that a file holds more than once ([067f14d](https://github.com/ExaDev/agent-permissions/commit/067f14d3cd58695a0dcf17e6999358ae8874a5b0))
* replace only the paths a codec models, as a text edit ([fabeae6](https://github.com/ExaDev/agent-permissions/commit/fabeae6b72374b0808b651474cc9893e0321c0f9))
* report a failed background sync instead of crashing the daemon ([d5709f5](https://github.com/ExaDev/agent-permissions/commit/d5709f5c6cc3469008335a5e8f70e827308b0949))
* run one daemon sync at a time and re-check a file just before replacing it ([dc5d856](https://github.com/ExaDev/agent-permissions/commit/dc5d85624d74a0fd679501970229cce50c9b974a))
* say which files were written when applying stops part way ([e66b7c7](https://github.com/ExaDev/agent-permissions/commit/e66b7c78735448cad8f00d71a4d2a7cdf13ca65f))
* stop sync only for the files it would write ([56784c3](https://github.com/ExaDev/agent-permissions/commit/56784c311bb22ee57e819cfc8c8d510441c235a6))
* stop sync when a file it would write exists and cannot be read ([b9bc281](https://github.com/ExaDev/agent-permissions/commit/b9bc281b4b06327e1c460860d8a2baa6f1c8b5cd))
* sync OpenCode's preferred config file and refuse to overwrite Codex and Crush files ([3afab23](https://github.com/ExaDev/agent-permissions/commit/3afab23500c0bde4b53405fa68ef3892d2010758))
* type sync's refusals, refuse a mismatched convert output, and treat end of input as no ([3c957fb](https://github.com/ExaDev/agent-permissions/commit/3c957fbeb613d86c45ab85be8ced59985d058b30))
* write back a Kiro allowedTools entry the codec does not map ([4ba1a96](https://github.com/ExaDev/agent-permissions/commit/4ba1a9660dadff47f90bd4f97e5f9f446d901626))
* write native configs atomically and only if they are unchanged since read ([335a18a](https://github.com/ExaDev/agent-permissions/commit/335a18afe94d0bfeca11cd0e4beaa1e66666f593))

### Documentation

* cite the OpenCode source that fixes the order of its config files ([99d3069](https://github.com/ExaDev/agent-permissions/commit/99d3069134c8d0f45f68fb7a3af783ef848dee0a))
* say that confine and convert merge into the canonical file and where a whole write stays ([94a7a9c](https://github.com/ExaDev/agent-permissions/commit/94a7a9c217b610c68b8333eb06ad21b7a4317b69))

### Tests

* cover the branch that keeps a replaced file's owner ([7ac43ce](https://github.com/ExaDev/agent-permissions/commit/7ac43ce18b99cb316b11e25d0d2402b985d24a3b))

## [6.6.6](https://github.com/ExaDev/agent-permissions/compare/v6.6.5...v6.6.6) (2026-11-14)

### CI

* add an aggregating Required Checks job ([f2da53b](https://github.com/ExaDev/agent-permissions/commit/f2da53b55968b8cc0454f1f437bc70c54ada59ab))
* format the aggregate and pinning tests with the project's lint rules ([b529c23](https://github.com/ExaDev/agent-permissions/commit/b529c23dc5ec304efa6d7396d0255e26c9083bf6))
* leave a job out of the aggregate only on an exact push-only condition ([7eb4bba](https://github.com/ExaDev/agent-permissions/commit/7eb4bba193ef3b92c20933aaea103266b54c2e28))
* match status functions in a job condition without regard to case ([01f0de4](https://github.com/ExaDev/agent-permissions/commit/01f0de42108f1292688f8b1b2077a0c7cf25bf54))
* pin every action and downloaded script to an immutable commit ([c9c02ce](https://github.com/ExaDev/agent-permissions/commit/c9c02ceae85f0438363f553331372bad40372387))
* state what the aggregate does with skipped jobs ([bdece5c](https://github.com/ExaDev/agent-permissions/commit/bdece5c0bf133c2b6129b6628a7501be9cfd65a7))
* verify the actionlint release archive against a fixed SHA-256 ([28cec54](https://github.com/ExaDev/agent-permissions/commit/28cec545c964c15772301218daf1257ad7efa691))

## [6.6.5](https://github.com/ExaDev/agent-permissions/compare/v6.6.4...v6.6.5) (2026-11-12)

### Documentation

* move reference sections out of the README into docs ([58fc26f](https://github.com/ExaDev/agent-permissions/commit/58fc26f90d13be7d47c50bbc61280c303cf62e6d))
* point the feature request template at the compatibility doc ([c9e29e1](https://github.com/ExaDev/agent-permissions/commit/c9e29e189967c2ee87e0d2239890d134a884979d))

## [6.6.4](https://github.com/ExaDev/agent-permissions/compare/v6.6.3...v6.6.4) (2026-11-11)

### CI

* **deps:** bump pnpm/action-setup in /.github/actions/setup ([83ebe27](https://github.com/ExaDev/agent-permissions/commit/83ebe271c86319aff271a148fab39ab1a7286668))

## [6.6.3](https://github.com/ExaDev/agent-permissions/compare/v6.6.2...v6.6.3) (2026-11-11)

### Bug Fixes

* **deps:** update the packages the high-severity audit flags ([e743801](https://github.com/ExaDev/agent-permissions/commit/e743801c89a16a19417b075a95b22330c85edd8a))
* point every repository reference at the ExaDev organisation ([19d6885](https://github.com/ExaDev/agent-permissions/commit/19d688543597f35ec347af8d3bf97881b3214202))
* publish to GitHub Packages under the organisation scope ([bf22af2](https://github.com/ExaDev/agent-permissions/commit/bf22af2a131f2b5434968f85c5e0435b0929ef3c))

### Styles

* format turbo.json with prettier ([a1cf980](https://github.com/ExaDev/agent-permissions/commit/a1cf980b4470e77988926c138846e91c0d41a2d4))

### Build

* **deps:** bump yaml ([0c55a82](https://github.com/ExaDev/agent-permissions/commit/0c55a82e221af3035d72d7816caaff1b7bae7452))

### CI

* **deps:** bump pnpm/action-setup from 6.1.0 to 6.1.1 ([0322627](https://github.com/ExaDev/agent-permissions/commit/03226272c643f95f51cadde9e0f99b382ca9c43d))

### Chores

* disable turbo agentGuidance, which replaces the AGENTS.md symlink with a regular file ([ee23e21](https://github.com/ExaDev/agent-permissions/commit/ee23e218aa258b03f9a37560b72b8eab4c935429))
* upgrade turbo to 2.11.5 and disable agentGuidance ([a26b776](https://github.com/ExaDev/agent-permissions/commit/a26b776d57652c3fadae022b297a23a24c46c0a3))

## [6.6.2](https://github.com/Mearman/agent-permissions/compare/v6.6.1...v6.6.2) (2026-10-02)

### Documentation

* use one shared badge set in the readme ([dcaf679](https://github.com/Mearman/agent-permissions/commit/dcaf67924e7f1c926e99b5812d04adb79525b153))

## [6.6.1](https://github.com/Mearman/agent-permissions/compare/v6.6.0...v6.6.1) (2026-10-02)

### Documentation

* add live usage charts to the readme ([50c9857](https://github.com/Mearman/agent-permissions/commit/50c9857253f94e1a7d46f21b45635d30bf557833))

## [6.6.0](https://github.com/Mearman/agent-permissions/compare/v6.5.0...v6.6.0) (2026-09-29)

### Features

* **evaluate:** accept a trilean predicate tree in when ([2c7b941](https://github.com/Mearman/agent-permissions/commit/2c7b9417915ac1ffbfbe3816d57f2b58cf8bb072))

### Build

* **deps:** bump the dev-dependencies group across 1 directory with 17 updates ([88fc798](https://github.com/Mearman/agent-permissions/commit/88fc798bdd46df9869b26166b6bbc7e6714e9ce6))
* **deps:** bump trilean from 1.4.1 to 1.6.3 ([ce095d8](https://github.com/Mearman/agent-permissions/commit/ce095d86e85b906f3751d97a91b6be2bbdcb4616))
* **deps:** bump trilean to the release with a synchronous evaluator ([4c9f700](https://github.com/Mearman/agent-permissions/commit/4c9f700ebdcd9aa6b84d2fe6a5ebf58a23549b47))

## [6.5.0](https://github.com/Mearman/agent-permissions/compare/v6.4.0...v6.5.0) (2026-09-29)

### Features

* **sync:** sync Oh My Pi's bash.patterns and approval mode ([a1d877f](https://github.com/Mearman/agent-permissions/commit/a1d877f8a0f3536cdfd180a2b8c18c376754ef7f))

### Bug Fixes

* **cli:** read and write the file a known config path names, not the default one ([af045c3](https://github.com/Mearman/agent-permissions/commit/af045c3703182d7c7d10189e9be0a731f5897845))

## [6.4.0](https://github.com/Mearman/agent-permissions/compare/v6.3.0...v6.4.0) (2026-09-29)

### Features

* **codec:** map the canonical default mode to Oh My Pi's approval mode ([ca2db34](https://github.com/Mearman/agent-permissions/commit/ca2db34f0e376902c1462ff69c73d80706fc65e5))

### Tests

* **codec:** take Oh My Pi's expected mode for each canonical mode from mapMode ([a978fc3](https://github.com/Mearman/agent-permissions/commit/a978fc3486ef5c59cb043eb757f98a0b290a870c))

## [6.3.0](https://github.com/Mearman/agent-permissions/compare/v6.2.4...v6.3.0) (2026-09-29)

### Features

* **codec:** write Codex execpolicy rules for command deny and ask rules ([0c6331a](https://github.com/Mearman/agent-permissions/commit/0c6331ac7d0dd3b775909b05b7d7261f6bf809ea))

## [6.2.4](https://github.com/Mearman/agent-permissions/compare/v6.2.3...v6.2.4) (2026-09-29)

### Bug Fixes

* **codec:** write Codex path rules under :workspace_roots or as absolute keys ([52776cf](https://github.com/Mearman/agent-permissions/commit/52776cf09063980b7ff5b385c0d59665673d62bd))

## [6.2.3](https://github.com/Mearman/agent-permissions/compare/v6.2.2...v6.2.3) (2026-09-29)

### Bug Fixes

* **codec:** stop the other codecs dropping or loosening rules without saying so ([91302ad](https://github.com/Mearman/agent-permissions/commit/91302add5d1b59f50fa88f0b4a6fd6d02cda53b0))

## [6.2.2](https://github.com/Mearman/agent-permissions/compare/v6.2.1...v6.2.2) (2026-09-29)

### Bug Fixes

* **loader:** fail on a policy file that cannot be used instead of skipping it ([bce8093](https://github.com/Mearman/agent-permissions/commit/bce809352d733108865a9c252c815b81fa923d37))

## [6.2.1](https://github.com/Mearman/agent-permissions/compare/v6.2.0...v6.2.1) (2026-09-29)

### CI

* audit with plain pnpm audit and stop opening fix pull requests ([5ce193c](https://github.com/Mearman/agent-permissions/commit/5ce193c277079de72f3ff38f87e5b70eb0f77106))

## [6.2.0](https://github.com/Mearman/agent-permissions/compare/v6.1.4...v6.2.0) (2026-09-29)

### Features

* **api:** replay a policy over a session transcript and suggest allow rules ([ea7e27b](https://github.com/Mearman/agent-permissions/commit/ea7e27ba779646caa850bbb8f19dbb668450a551))
* **cli:** add replay and suggest commands over session transcripts ([8894b4f](https://github.com/Mearman/agent-permissions/commit/8894b4f54435b4ab7beae221553192166df7c137))
* **cli:** generate read and edit confinement rules with confine ([d528a02](https://github.com/Mearman/agent-permissions/commit/d528a027affe30fe0c49edf9c3fcacdd4f02b70d))
* **codec:** add a codec for Oh My Pi that refuses what it cannot enforce ([98b69e8](https://github.com/Mearman/agent-permissions/commit/98b69e854c376f3c969116bdce55a9e4fff85fa5))
* **evaluate:** compile a policy once for repeated evaluation ([6ddb8a5](https://github.com/Mearman/agent-permissions/commit/6ddb8a5a4a770f8d591c706999f6ca96cf9cec62))
* **evaluate:** compile permission patterns with trilean's pattern builders ([2de2e9f](https://github.com/Mearman/agent-permissions/commit/2de2e9fc7efa478fb3c7f6d72bca7c8d736913fd))
* **evaluate:** condition rules on actors and roles, and name who may approve an ask ([61108af](https://github.com/Mearman/agent-permissions/commit/61108af2275262537af4c904aa726ce1dd5d6317))
* **evaluate:** condition rules on environment variables and the git remote ([b1c9dc8](https://github.com/Mearman/agent-permissions/commit/b1c9dc8e78f22e572dece28e2854c6a5510c5c65))
* **evaluate:** enforce delegation.maxDepth and delegation.nonDelegable ([2edebe0](https://github.com/Mearman/agent-permissions/commit/2edebe0c879f0bd8cdfa8674fed1098286252c6e))
* **evaluate:** explain which rule and layer decided a tool call ([d9d176e](https://github.com/Mearman/agent-permissions/commit/d9d176ebff81418ce0fad58fb628f2627e644f72))
* **evaluate:** hide the tool of a deny rule marked hidden ([9592e22](https://github.com/Mearman/agent-permissions/commit/9592e226ec96f003fed453909c18892c19614b94))
* **loader:** let a layer bound what deeper layers can allow ([c80dd17](https://github.com/Mearman/agent-permissions/commit/c80dd179d131591f3d8354f8556ed489e7b347d2))
* **loader:** watch the layer files and report the policy when it changes ([5cc3221](https://github.com/Mearman/agent-permissions/commit/5cc32214b3c8f06aa2ac60d38388e6a3eb0fc520))
* **mcp:** answer permission prompts from the policy as an MCP tool ([8b7d816](https://github.com/Mearman/agent-permissions/commit/8b7d816c9005337e5d58cbe05eaf87b2dc84f4f3))
* **schema:** let a profile extend other profiles ([b8705b5](https://github.com/Mearman/agent-permissions/commit/b8705b5ae75d1a53eb8e5c16c3d6941922f36d5c))

### Bug Fixes

* **ci:** ban inline eslint-disable comments repo-wide, not just in the typed TS program ([88ddbbf](https://github.com/Mearman/agent-permissions/commit/88ddbbfc2f0936347726a9c1c75817fd67335fcd))
* **ci:** guard against Claude-Session trailers and non-linear merges ([89540af](https://github.com/Mearman/agent-permissions/commit/89540afa6eb7f38bf3ad1f0a9de2622751bdda57))
* **ci:** keep the audit fixes when the override prune install fails ([db63fff](https://github.com/Mearman/agent-permissions/commit/db63fff7d579b61656c6c12b5cee077db769728f))
* **ci:** make .husky/pre-commit executable ([177b153](https://github.com/Mearman/agent-permissions/commit/177b153b3e1387c222c38a0d6ee815e56301f7c4))
* **ci:** push the release over SSH with a deploy key the ruleset lets bypass ([eff616d](https://github.com/Mearman/agent-permissions/commit/eff616d79de24fdae556cc1953ec47ca9d089f4c))
* **ci:** reject non-conventional commit subject casing and length ([6b5b7dc](https://github.com/Mearman/agent-permissions/commit/6b5b7dc2e953df807ec3b3f92450e1439fb29981))
* **ci:** release and open the audit fix PR with a token that can bypass the ruleset ([864e47d](https://github.com/Mearman/agent-permissions/commit/864e47d841282633ab8d6459b7ffe2265c540a20))
* **ci:** stop exporting the file snapshot type used only by the prune interface ([4a99961](https://github.com/Mearman/agent-permissions/commit/4a999615db651cb9e57f86eb8e6e4ac0c523e813))
* **codec:** refuse an ask that names approvers instead of letting anyone approve it ([c115f47](https://github.com/Mearman/agent-permissions/commit/c115f47f2db007babbc0b52055e820351b06860e))
* **codec:** refuse Codex deny and ask rules it cannot enforce ([96c2e32](https://github.com/Mearman/agent-permissions/commit/96c2e322dc5f6fcb7ed418bd185318e7bee1d353))
* **deps:** apply aged security overrides ([6456fed](https://github.com/Mearman/agent-permissions/commit/6456fedde9b91eb0a998c83d87afe1ae494565c8))
* **deps:** remove the duplicated zod entries from the lockfile ([dcbb26d](https://github.com/Mearman/agent-permissions/commit/dcbb26da41e5a379e0293ba06b5c61e7f5b399be))
* **evaluate:** judge each command in a shell line separately ([7cfe323](https://github.com/Mearman/agent-permissions/commit/7cfe323037cdf9a0120686abd01e725fd586f25a))
* **evaluate:** treat a condition on a missing context field as unknown ([3e7e326](https://github.com/Mearman/agent-permissions/commit/3e7e3264ae8da4c83596113d66527c9a26b57902))
* **loader:** keep rules that differ only in their condition when deduplicating ([8ef8d6c](https://github.com/Mearman/agent-permissions/commit/8ef8d6c265326c88e882d38b37dc16b891bbe2a6))
* **mcp:** judge a prompted file path in both absolute and relative form ([3e6076f](https://github.com/Mearman/agent-permissions/commit/3e6076fa9add86c0e4c57814d234e77e9c2a6ca4))
* **release:** pin the changelog preset to the major the notes writer supports ([a67c305](https://github.com/Mearman/agent-permissions/commit/a67c305e941a096f02f4adc804f07427d60705ed))
* **release:** push over SSH so the deploy key is used ([e106d85](https://github.com/Mearman/agent-permissions/commit/e106d85056c34d20c82dc8a1db02d07d3a58d7f1))
* **sync:** keep roles and only tighten delegation when merging layers ([8c91242](https://github.com/Mearman/agent-permissions/commit/8c91242cdd55b5c46c2c4d4c9f010652a1e7f041))
* **sync:** report agents whose codec refuses the policy instead of skipping them ([c64924b](https://github.com/Mearman/agent-permissions/commit/c64924b925a2fcd5a32fc8d7305accb98aaf0bb0))

### Refactoring

* **evaluate:** describe what decided a step in one shared helper ([1451fb7](https://github.com/Mearman/agent-permissions/commit/1451fb7de5132394ba672a6be9c0c0515259a8c5))

### Documentation

* add issue templates and a pull request template ([315b7ab](https://github.com/Mearman/agent-permissions/commit/315b7abc33ca52471edb80169eff6d7375ef2298))

### Styles

* adopt markmv's prettier config with jsdoc formatting ([3ed589c](https://github.com/Mearman/agent-permissions/commit/3ed589cac6eb865e06e3919c801a3c4ef01a2d1f))
* simplify prettier config to double-quotes-only ([d4f51ad](https://github.com/Mearman/agent-permissions/commit/d4f51ad584799c3f0b8c6fa7e4dcb49e6709c98f))

### Tests

* **evaluate:** check the shell splitter against commands bash runs ([1bbb63a](https://github.com/Mearman/agent-permissions/commit/1bbb63a5b188bef2fd1a14d0005a23f20970afb4))
* **evaluate:** pin literal matching of a glob holding the placeholder text ([dbddc75](https://github.com/Mearman/agent-permissions/commit/dbddc75e00aaaaf76f20e28c0ef74f9ea8bb61a5))

### Build

* **deps:** bump @modelcontextprotocol/sdk from 1.29.0 to 1.30.0 ([6e3b7d4](https://github.com/Mearman/agent-permissions/commit/6e3b7d440fe4fd03cffd175b0b9fc7720963f1ae))
* **deps:** bump @semantic-release/git from 10.0.1 to 11.0.1 ([3282108](https://github.com/Mearman/agent-permissions/commit/328210815f2f7f0eb3d417cdd9edf5eb700eadb9))
* **deps:** bump the dev-dependencies group across 1 directory with 11 updates ([50ba2e4](https://github.com/Mearman/agent-permissions/commit/50ba2e4b87c2e20c044a8f1b4ca60c7f2239a44f))
* **deps:** bump the dev-dependencies group with 11 updates ([0bf2b86](https://github.com/Mearman/agent-permissions/commit/0bf2b86a695745ebce9a5a56fb68e1123ff4758c))
* **deps:** bump the dev-dependencies group with 8 updates ([bdc19c4](https://github.com/Mearman/agent-permissions/commit/bdc19c4b284d1c517124538388d440b9dbe2a574))
* **deps:** bump trilean from 1.3.0 to 1.4.1 ([606c614](https://github.com/Mearman/agent-permissions/commit/606c614841ae57f55f917b5a43d4cc647418e102))
* **deps:** bump zod from 4.4.3 to 4.5.4 ([9eb8cd4](https://github.com/Mearman/agent-permissions/commit/9eb8cd4b5f3e63285a5934feeb5a90cf46d3c733))
* **deps:** bump zod from 4.5.4 to 4.6.5 ([862cce2](https://github.com/Mearman/agent-permissions/commit/862cce21a7b0afa0a1a2f61c49875d0f8a792f1f))

### CI

* **deps:** bump pnpm/action-setup from 6.0.10 to 6.1.0 ([c052d97](https://github.com/Mearman/agent-permissions/commit/c052d97955650f992e7904831f3f5b0810cc41a1))
* **deps:** bump pnpm/action-setup in /.github/actions/setup ([b2eb6f8](https://github.com/Mearman/agent-permissions/commit/b2eb6f80dfdd439677859aae6030da4eb73c51c9))
* **deps:** route dependabot PRs to Mearman for review ([ccf701f](https://github.com/Mearman/agent-permissions/commit/ccf701fac44162ac153075dcb956b0e8cb74b9f9))

### Chores

* **build:** derive eslint ignores from .gitignore via includeIgnoreFile ([3e7aa96](https://github.com/Mearman/agent-permissions/commit/3e7aa968b0d76e7c16fe624c3e39eda94e510e12))

## [6.1.4](https://github.com/Mearman/agent-permissions/compare/v6.1.3...v6.1.4) (2026-08-23)

## [6.1.3](https://github.com/Mearman/agent-permissions/compare/v6.1.2...v6.1.3) (2026-08-23)

## [6.1.2](https://github.com/Mearman/agent-permissions/compare/v6.1.1...v6.1.2) (2026-08-23)

## [6.1.1](https://github.com/Mearman/agent-permissions/compare/v6.1.0...v6.1.1) (2026-08-23)

### Bug Fixes

* **ci:** capture gh pr checks and age-check exit codes without aborting under -e ([9e7a443](https://github.com/Mearman/agent-permissions/commit/9e7a443ff97028ec9a5af1122a4d9dda7bd1ba24)), closes [#16](https://github.com/Mearman/agent-permissions/issues/16)

## [6.1.0](https://github.com/Mearman/agent-permissions/compare/v6.0.4...v6.1.0) (2026-08-23)

### Features

* **ci:** let Dependabot see the actions pinned inside the composite ([f13e056](https://github.com/Mearman/agent-permissions/commit/f13e0564c7ef67c617a00d5d3480b918e5e80ba6))

## [6.0.4](https://github.com/Mearman/agent-permissions/compare/v6.0.3...v6.0.4) (2026-08-23)

### Tests

* add a harmless comment to the composite setup action ([bcd4300](https://github.com/Mearman/agent-permissions/commit/bcd430043d35f7fd032d3d7183b6903cab426032))
* check out the repo before the probe attempts its merge ([9ba3383](https://github.com/Mearman/agent-permissions/commit/9ba3383b57bf691b30552f535e995dc49e684225))
* probe whether GITHUB_TOKEN can merge a PR touching only .github/actions ([3808815](https://github.com/Mearman/agent-permissions/commit/3808815ee82ca9df984f78b86a20b6804bfc3155))

### Chores

* **ci:** remove the token-scope diagnostic workflow ([08f4a1c](https://github.com/Mearman/agent-permissions/commit/08f4a1c7033c135bb148a02c5e808fd0cd8d5e24))

## [6.0.3](https://github.com/Mearman/agent-permissions/compare/v6.0.2...v6.0.3) (2026-08-23)

### Bug Fixes

* **ci:** dispatch a release run after a GITHUB_TOKEN dependency-bump merge ([c96f6de](https://github.com/Mearman/agent-permissions/commit/c96f6de5bd815910e2f0088089e6af1a87a4dbfb))

## [6.0.2](https://github.com/Mearman/agent-permissions/compare/v6.0.1...v6.0.2) (2026-08-23)

### Bug Fixes

* **build:** exempt the release-rewritten plugin manifest from format gating ([f367144](https://github.com/Mearman/agent-permissions/commit/f367144a6f37b80b8946b43d3deb219ae3683a36))
* **ci:** carry the npm registry through the shared setup action ([21a7512](https://github.com/Mearman/agent-permissions/commit/21a7512a0c81482466faf25eaf49f90e6648b837))

## [6.0.1](https://github.com/Mearman/agent-permissions/compare/v6.0.0...v6.0.1) (2026-08-23)

### Bug Fixes

* **ci:** publish the MCP entry through agent-perms and authenticate the registry guard ([a1d7c7c](https://github.com/Mearman/agent-permissions/commit/a1d7c7c41eae75a669fc1308f6db7ecf8bc38196))

## [6.0.0](https://github.com/Mearman/agent-permissions/compare/v5.11.3...v6.0.0) (2026-08-23)

### ⚠ BREAKING CHANGES

* engines.node is now >=24; consumers on Node 18-23 can
no longer install this package.

### Features

* **build:** complete the turbo graph and make pre-push the full gate ([1257f1a](https://github.com/Mearman/agent-permissions/commit/1257f1a1129beeb44ddf55265eea7b250a6a77a9))
* **build:** one eslint gate for every file type, plus knip and package checks ([10182f0](https://github.com/Mearman/agent-permissions/commit/10182f03eaa42986521382eebbf92696cadb3e84))
* **build:** prettier coverage for the YAML, JSON, and Markdown surface ([1e9cdc6](https://github.com/Mearman/agent-permissions/commit/1e9cdc62786240b02b0042f13153d1c86359567c))
* **build:** raise lint to the full strictness set and eliminate every type assertion ([cb42ad1](https://github.com/Mearman/agent-permissions/commit/cb42ad1008b476f2c38dab258b8c3caff86d11c2))
* **ci:** prune inert security overrides instead of accumulating them ([cc750c8](https://github.com/Mearman/agent-permissions/commit/cc750c87e42112f1d65d9865131184d8b858580b))
* **ci:** rebuild the pipeline around a shared setup action and real gates ([37b737b](https://github.com/Mearman/agent-permissions/commit/37b737b9b53cf130ff5fe55ce9d8e33754b9bcb0))
* dogfood the product with a committed .agents/permissions.json ([d757900](https://github.com/Mearman/agent-permissions/commit/d757900872f460b943c17a4957183545483fef06))
* require Node 24, the current LTS, as the baseline ([2825ddc](https://github.com/Mearman/agent-permissions/commit/2825ddc18f95d1c4ce0fd5d4f457e71417d80369))

### Bug Fixes

* **build:** cover plain-JS files, type to the runtime floor, and close the turbo cache gaps ([e525c1a](https://github.com/Mearman/agent-permissions/commit/e525c1aee23a82ad5f92db63b40beb388f09639c))
* **ci:** align action pins and repair output plumbing in the pipeline ([7010001](https://github.com/Mearman/agent-permissions/commit/701000181cedad26c9966370860315b4626ce968))
* **ci:** judge override inertness by the selector and roll back prunes honestly ([c7ac3e9](https://github.com/Mearman/agent-permissions/commit/c7ac3e9a1204c4c34d8f9856fccf4c6fc9ab6a44))
* **ci:** scope the turbo cache key per node version ([ef40087](https://github.com/Mearman/agent-permissions/commit/ef400871724d30ab1d48a98c5797d1043dc99c93))
* **cli:** treat an explicit --help as a successful invocation ([ea0b3ec](https://github.com/Mearman/agent-permissions/commit/ea0b3ec1cff12238591e54a7dff851008866c3a0))
* **pkg:** point the MCP registry entry at the alias that exists ([745bcb4](https://github.com/Mearman/agent-permissions/commit/745bcb41575fc0aa330c3e65aa4260ba2b8404c4))
* **pkg:** restore bare-package resolution with a root exports entry ([3dea947](https://github.com/Mearman/agent-permissions/commit/3dea9479e5f462540479bdf99849f4ec763b5847))
* **release:** accept the pkg scope for package-manifest commits ([f54eccd](https://github.com/Mearman/agent-permissions/commit/f54eccd5626e456bf51f5c1ad294de7f9e3eb777))
* **release:** drive commitlint and semantic-release from one commitTypes source ([bd27df2](https://github.com/Mearman/agent-permissions/commit/bd27df2e8fc06e4649efabf7baf9162caa4faaa1))
* **release:** stamp server.json's version fields on every release ([c20a625](https://github.com/Mearman/agent-permissions/commit/c20a625f41643b8db50ceee1c2086d7f0280327d))

### Documentation

* add a security policy, contributing guide, and LF normalisation ([71aaf07](https://github.com/Mearman/agent-permissions/commit/71aaf072c3d647387914f7bc125f2a60d4e8d49a))

### Tests

* **ci:** unit-test the CI helper scripts' pure logic ([91a66a0](https://github.com/Mearman/agent-permissions/commit/91a66a063c6525e55e9d785df704eddd013b6c91))
* **cli:** run every CLI invocation from a throwaway cwd ([3453086](https://github.com/Mearman/agent-permissions/commit/3453086350f89893bfa41d007cf8fae27f9896af))
* **schema:** hold the committed JSON schema against the schema source ([ffc0cee](https://github.com/Mearman/agent-permissions/commit/ffc0cee3b2cf750605e52e7ce19b855ee3ddae3c))

## [5.11.3](https://github.com/Mearman/agent-permissions/compare/v5.11.2...v5.11.3) (2026-08-23)

### Bug Fixes

* **ci:** skip workflow-file bumps gracefully instead of failing the merge sweep ([80ae9aa](https://github.com/Mearman/agent-permissions/commit/80ae9aac5c489995ac51aeeb0c2579a27c0f0b46))

### CI

* **deps:** bump actions/cache from 5 to 6 ([aced775](https://github.com/Mearman/agent-permissions/commit/aced775539bccc8d47a11fd97d4b3b2805f4e932))
* **deps:** bump actions/checkout from 6 to 7 ([d39fec6](https://github.com/Mearman/agent-permissions/commit/d39fec66c178874cea47d20c84f8debad2b67d97))
* **deps:** bump actions/setup-node from 6 to 7 ([9713547](https://github.com/Mearman/agent-permissions/commit/9713547eda549d1317b065a107bd9d7ecb30d4a6))
* **deps:** bump pnpm/action-setup from 6.0.5 to 6.0.10 ([ab0d655](https://github.com/Mearman/agent-permissions/commit/ab0d65571f5b2053a8730aaa3bf4ff4f38ae5fd7))

## [5.11.2](https://github.com/Mearman/agent-permissions/compare/v5.11.1...v5.11.2) (2026-08-22)

### Bug Fixes

* **ci:** read gh pr checks' verdict from its exit code, not its output ([a26a743](https://github.com/Mearman/agent-permissions/commit/a26a7439b5f4a7f5950d9e1bebba62f0574fdc7c))

## [5.11.1](https://github.com/Mearman/agent-permissions/compare/v5.11.0...v5.11.1) (2026-08-22)

### Bug Fixes

* **ci:** gate the audit fix PR on its own CI run instead of branch protection ([c05322c](https://github.com/Mearman/agent-permissions/commit/c05322c2ba7156a3e7e4c1975f56503d761090a3))

## [5.11.0](https://github.com/Mearman/agent-permissions/compare/v5.10.0...v5.11.0) (2026-08-22)

### Features

* **ci:** land the audit auto-fix through a PR instead of a direct push ([b098e5c](https://github.com/Mearman/agent-permissions/commit/b098e5c08ba83b9d654f1734ae5572c9636d065c))

## [5.10.0](https://github.com/Mearman/agent-permissions/compare/v5.9.5...v5.10.0) (2026-08-22)

### Features

* **ci:** auto-fix aged security overrides and gate merges by dependency age ([6bc4924](https://github.com/Mearman/agent-permissions/commit/6bc4924412c99593b81d6663abd1fc9bb55f6932))

### Bug Fixes

* add bugs.url to package.json for npm metadata ([4dab097](https://github.com/Mearman/agent-permissions/commit/4dab097664864283a0a4bacbec02c3d2e096d642))
* **ci:** stop the audit auto-fix from drifting unrelated dependency versions ([cdddfd9](https://github.com/Mearman/agent-permissions/commit/cdddfd9236a4a0782ea5a7a8af11a987f5655c31))
* **deps:** apply aged security overrides ([d56b679](https://github.com/Mearman/agent-permissions/commit/d56b679be1186c3c6b72947fc17a4c22a0a3459c))
* **deps:** block installs of packages published within the last 7 days ([92a3b8d](https://github.com/Mearman/agent-permissions/commit/92a3b8d1d94109458ac44fb146defbfe433bfeac))

## [5.9.5](https://github.com/Mearman/agent-permissions/compare/v5.9.4...v5.9.5) (2026-05-12)

### Documentation

* fix formatting and SchemaStore link ([ff7c729](https://github.com/Mearman/agent-permissions/commit/ff7c729398b7be3431fef134f38819cc45b58b1f))

## [5.9.4](https://github.com/Mearman/agent-permissions/compare/v5.9.3...v5.9.4) (2026-05-12)

### Chores

* add mcp, mcp-server, sync, crush, zod keywords ([c49bd70](https://github.com/Mearman/agent-permissions/commit/c49bd70b729e6a615796c465bfe68b6478420647))

## [5.9.3](https://github.com/Mearman/agent-permissions/compare/v5.9.2...v5.9.3) (2026-05-12)

### Documentation

* update SchemaStore status — merged ([bba0114](https://github.com/Mearman/agent-permissions/commit/bba0114d8b2b6ac9ef1c4093b939b7a7e174e7ee))

## [5.9.2](https://github.com/Mearman/agent-permissions/compare/v5.9.1...v5.9.2) (2026-05-12)

### Documentation

* add mcp CLI subcommand, fix $schema URL consistency ([41e1e2d](https://github.com/Mearman/agent-permissions/commit/41e1e2d61131ef27a2c565fc475cefa102cf09dc))

## [5.9.1](https://github.com/Mearman/agent-permissions/compare/v5.9.0...v5.9.1) (2026-05-12)

### Documentation

* add MCP server and plugin marketplace installation instructions ([92eaddc](https://github.com/Mearman/agent-permissions/commit/92eaddc4615c9cd42e5f834aae7271bd9b7de435))

## [5.9.0](https://github.com/Mearman/agent-permissions/compare/v5.8.0...v5.9.0) (2026-05-12)

### Features

* **release:** auto-sync plugin.json version via semantic-release ([c2523e8](https://github.com/Mearman/agent-permissions/commit/c2523e8a3ec715b19125f1f4961db2efb4103225))

## [5.8.0](https://github.com/Mearman/agent-permissions/compare/v5.7.0...v5.8.0) (2026-05-12)

### Features

* **mcp:** use npm source for marketplace plugin entry ([65ca648](https://github.com/Mearman/agent-permissions/commit/65ca64854e8b4697e298f87053aa9cd447f9beea))

### Bug Fixes

* **mcp:** remove hardcoded version from plugin.json ([7bc8e27](https://github.com/Mearman/agent-permissions/commit/7bc8e27ed6426300ba888f4d9e17b1291efa1ad3))

## [5.7.0](https://github.com/Mearman/agent-permissions/compare/v5.6.0...v5.7.0) (2026-05-12)

### Features

* **mcp:** add Claude Code marketplace plugin support ([63fb629](https://github.com/Mearman/agent-permissions/commit/63fb6296865a2095a6cac8c976f3f5ad5cd13b4b))

## [5.6.0](https://github.com/Mearman/agent-permissions/compare/v5.5.1...v5.6.0) (2026-05-12)

### Features

* **mcp:** add .mcp.json and server.json for Claude Code plugin support ([94d0386](https://github.com/Mearman/agent-permissions/commit/94d0386ba7af7474df17c8a7f62ef98bf13a8fb4))

## [5.5.1](https://github.com/Mearman/agent-permissions/compare/v5.5.0...v5.5.1) (2026-05-12)

### Chores

* **release:** trigger republish for new alias packages ([6c01ae0](https://github.com/Mearman/agent-permissions/commit/6c01ae0d667d247df8a53ba93b9180f9120bfb81))

## [5.5.0](https://github.com/Mearman/agent-permissions/compare/v5.4.0...v5.5.0) (2026-05-12)

### Features

* **ci:** publish alias packages agent-permissions-mcp, permissions-mcp, permission-mcp ([dd8179f](https://github.com/Mearman/agent-permissions/commit/dd8179f7579f817b5c33f75dfdd99b9debd66d7e))

## [5.4.0](https://github.com/Mearman/agent-permissions/compare/v5.3.0...v5.4.0) (2026-05-12)

### Features

* **mcp:** add MCP sync server and sync config to schema ([4cfca36](https://github.com/Mearman/agent-permissions/commit/4cfca3645b135dd1afcf282eb22a79a22800428f))

## [5.3.0](https://github.com/Mearman/agent-permissions/compare/v5.2.2...v5.3.0) (2026-05-12)

### Features

* **sync:** inject $schema into generated canonical files ([3548e19](https://github.com/Mearman/agent-permissions/commit/3548e19976c007f2d75734974e3611aa78b70752))

## [5.2.2](https://github.com/Mearman/agent-permissions/compare/v5.2.1...v5.2.2) (2026-05-12)

### Chores

* **build:** regenerate JSON schema with with/without/up fields ([e1bca37](https://github.com/Mearman/agent-permissions/commit/e1bca37432369bd7d61e25d2ec3495aad37392aa))
* **deps:** update commitlint scopes for all modules ([8421258](https://github.com/Mearman/agent-permissions/commit/8421258117e077d20202dc5832bb68300a792c9b))

## [5.2.1](https://github.com/Mearman/agent-permissions/compare/v5.2.0...v5.2.1) (2026-05-11)

### Bug Fixes

* **ci:** skip husky hooks in release job ([c081c48](https://github.com/Mearman/agent-permissions/commit/c081c48a0288c5258d1ee0f1a5de0f6e781c48ef))
* **ci:** use --notes-file for release body update ([7690d04](https://github.com/Mearman/agent-permissions/commit/7690d04adf78c1a80fda3527db23e84c1946ac28))

## [5.2.0](https://github.com/Mearman/agent-permissions/compare/v5.1.3...v5.2.0) (2026-05-11)

### Features

* include schema download URL in release body and README ([f4d294d](https://github.com/Mearman/agent-permissions/commit/f4d294d304d873a5fcac28bbbc6fd82e3d74ab84))

## [5.1.3](https://github.com/Mearman/agent-permissions/compare/v5.1.2...v5.1.3) (2026-05-11)

### Bug Fixes

* **ci:** upload schema to GitHub Release via gh CLI ([287bb89](https://github.com/Mearman/agent-permissions/commit/287bb8928bdfbc5ad9313f15f1f58f8983c6f5f3))

## [5.1.2](https://github.com/Mearman/agent-permissions/compare/v5.1.1...v5.1.2) (2026-05-11)

### Bug Fixes

* **ci:** pin Node 22 for release job ([c433edb](https://github.com/Mearman/agent-permissions/commit/c433edbb4c86f373de91954274b1d0454982b0c4))

## [5.1.1](https://github.com/Mearman/agent-permissions/compare/v5.1.0...v5.1.1) (2026-05-11)

### Chores

* gitignore .agents/ test artefacts ([475a353](https://github.com/Mearman/agent-permissions/commit/475a353771dba037c6affd7343203b9d7c4cecf9))

## [5.1.0](https://github.com/Mearman/agent-permissions/compare/v5.0.7...v5.1.0) (2026-05-11)

### Features

* attach schema to GitHub Release assets ([d0d0d41](https://github.com/Mearman/agent-permissions/commit/d0d0d41cd3839036ea0e4c43089d079915f21571))

## [5.0.7](https://github.com/Mearman/agent-permissions/compare/v5.0.6...v5.0.7) (2026-05-11)

### Tests

* add sync branch coverage tests (8 new, 378 total) ([54d8e4f](https://github.com/Mearman/agent-permissions/commit/54d8e4f4e732db4785898429e9e51a89a4ea8533))

## [5.0.6](https://github.com/Mearman/agent-permissions/compare/v5.0.5...v5.0.6) (2026-05-11)

### Tests

* comprehensive CLI tests (39 new, 370 total) ([4699704](https://github.com/Mearman/agent-permissions/commit/469970428fc1e2cef7032e1bfb547bf82f1de9f8))

## [5.0.5](https://github.com/Mearman/agent-permissions/compare/v5.0.4...v5.0.5) (2026-05-11)

### Tests

* add unit tests for agent-files.ts (39 new tests) ([96b76c6](https://github.com/Mearman/agent-permissions/commit/96b76c664fca1828d3161a279041da69fe05cc1f))

## [5.0.4](https://github.com/Mearman/agent-permissions/compare/v5.0.3...v5.0.4) (2026-05-11)

### Refactoring

* extract shared merge utilities into evaluate.ts ([94c50cf](https://github.com/Mearman/agent-permissions/commit/94c50cfe93dc40dc9763b62ecc2a64406374d74a))

## [5.0.3](https://github.com/Mearman/agent-permissions/compare/v5.0.2...v5.0.3) (2026-05-11)

### Refactoring

* shared result types for parseJson, validatePolicy, decodeNative ([bc85871](https://github.com/Mearman/agent-permissions/commit/bc85871f2f43bcb1304b648bb5474f3db7b48e19))

## [5.0.2](https://github.com/Mearman/agent-permissions/compare/v5.0.1...v5.0.2) (2026-05-11)

### Refactoring

* extract per-agent extract/wrap into AgentFileDef ([11f8c00](https://github.com/Mearman/agent-permissions/commit/11f8c00e5e38907843837a75b2a80baae531cedf))

## [5.0.1](https://github.com/Mearman/agent-permissions/compare/v5.0.0...v5.0.1) (2026-05-11)

### Refactoring

* extract shared agent-files module, DRY cli and sync ([c01a077](https://github.com/Mearman/agent-permissions/commit/c01a0778d0b176d872ba9b8fca5e645ffcdf6611))

## [5.0.0](https://github.com/Mearman/agent-permissions/compare/v4.9.0...v5.0.0) (2026-05-11)

### ⚠ BREAKING CHANGES

* — all inputs/outputs via flags, no positional args.

- `--from`/`--input`/`--in` accept format name (finds default file),
  file path, or `-` for stdin
- `--to` accepts format name (writes to default file) or file path
- `--output`/`--out`/`-o` override destination file or `-` for stdout
- `validate --input`/`--in` replaces positional arg
- `check --policy-file` replaces positional arg
- `sync --working-dir`/`-d` replaces positional arg
- Format names resolve to default config file locations (walk-up for input)
- `strict: true` for parseArgs — proper type narrowing via firstString/allStrings

### Features

* rewrite CLI — no positionals, format names resolve to file paths ([8d08397](https://github.com/Mearman/agent-permissions/commit/8d08397bab81f27fb287da4e1602ea5b0e107ab1))

### Documentation

* rewrite CLI section for flag-only, format-to-file resolution ([629f2cc](https://github.com/Mearman/agent-permissions/commit/629f2cc2e896dc88f5cae9e9147b3e0acb9761ec))

## [4.9.0](https://github.com/Mearman/agent-permissions/compare/v4.8.0...v4.9.0) (2026-05-11)

### Features

* resolve --from/--to/--with from agent names or config file paths ([ab69636](https://github.com/Mearman/agent-permissions/commit/ab69636084f7502eecb6f1d46864be52a377c40c))

### Bug Fixes

* enforce strict ESLint — no floating promises, no unused vars, no type assertions ([bcba5d9](https://github.com/Mearman/agent-permissions/commit/bcba5d9f14de8b4f26fa3d22559b6c03d42074a5))
* restore strict ESLint rules — remove assertion and unused-var relaxations ([43b8b00](https://github.com/Mearman/agent-permissions/commit/43b8b0033a937d9b4b3cb7998791e184a77a2a8e))

## [4.8.0](https://github.com/Mearman/agent-permissions/compare/v4.7.1...v4.8.0) (2026-05-11)

### Features

* extract programmatic API from CLI into src/api.ts ([0518661](https://github.com/Mearman/agent-permissions/commit/0518661612fcaf31d1178626abb496664a6c9a9d))

### Documentation

* document programmatic API and sync import in README ([cf9862d](https://github.com/Mearman/agent-permissions/commit/cf9862d8d89705749cede7161f0c72595cd0fe9e))

## [4.7.1](https://github.com/Mearman/agent-permissions/compare/v4.7.0...v4.7.1) (2026-05-11)

### Documentation

* add CLI section to README ([905bf73](https://github.com/Mearman/agent-permissions/commit/905bf73d7a7ecc473e6c10b40b3f0afcc2dbfc8f))

## [4.7.0](https://github.com/Mearman/agent-permissions/compare/v4.6.0...v4.7.0) (2026-05-11)

### Features

* auto-detect input format when --from is omitted ([d7acf2e](https://github.com/Mearman/agent-permissions/commit/d7acf2ed52313b41fe03b6ed2ba1dcdab702f110))

## [4.6.0](https://github.com/Mearman/agent-permissions/compare/v4.5.0...v4.6.0) (2026-05-11)

### Features

* add --out/-o flag to convert for writing output to a file ([0220f3f](https://github.com/Mearman/agent-permissions/commit/0220f3fef1219a35aeba96eb201a87cc12188674))

## [4.5.0](https://github.com/Mearman/agent-permissions/compare/v4.4.0...v4.5.0) (2026-05-11)

### Features

* add --compact and --verbose flags to convert command ([7db8c2d](https://github.com/Mearman/agent-permissions/commit/7db8c2d54bb43b8f847bf88a9f479b14c31dca04))

## [4.4.0](https://github.com/Mearman/agent-permissions/compare/v4.3.1...v4.4.0) (2026-05-11)

### Features

* add shorthand flags for all CLI options ([4351111](https://github.com/Mearman/agent-permissions/commit/4351111c4af914cf39bc2eed111ff818d6cc9a81))

## [4.3.1](https://github.com/Mearman/agent-permissions/compare/v4.3.0...v4.3.1) (2026-05-11)

### Refactoring

* split flag semantics between convert and sync ([c2a6cb3](https://github.com/Mearman/agent-permissions/commit/c2a6cb356ff3ed5dd33341c4677ff01c81bf19a5))

## [4.3.0](https://github.com/Mearman/agent-permissions/compare/v4.2.0...v4.3.0) (2026-05-11)

### Features

* add sync command for bidirectional agent config merging ([b807287](https://github.com/Mearman/agent-permissions/commit/b807287ed880fa2124ca41c17a5f78331ba15406))

### Tests

* add 11 tests for sync command ([869bb85](https://github.com/Mearman/agent-permissions/commit/869bb85a1e1e777b3e79d06fe1f0219db493bfb5))

## [4.2.0](https://github.com/Mearman/agent-permissions/compare/v4.1.0...v4.2.0) (2026-05-11)

### Features

* add Kiro codec — decode/encode Amazon Kiro agent configs ([7cc4f6e](https://github.com/Mearman/agent-permissions/commit/7cc4f6ec9b9295725c4c4b655cc1a0120e3c2562))

## [4.1.0](https://github.com/Mearman/agent-permissions/compare/v4.0.0...v4.1.0) (2026-05-11)

### Features

* add CLI binary for converting, validating, and checking policies ([fb4b086](https://github.com/Mearman/agent-permissions/commit/fb4b0861a52dfcbaeec3946168475e93fe39ecb6))
* add ruleToString and collectRules helpers to evaluate module ([200eb9e](https://github.com/Mearman/agent-permissions/commit/200eb9eaa3806337be3122b2e4a7e8a6e6eda26d))

### Bug Fixes

* make test task depend on build for CLI binary ([0bf1984](https://github.com/Mearman/agent-permissions/commit/0bf1984a1ad5f5e958c85fd136264a605199c67e))

### Refactoring

* codecs produce/consume unified rules[] instead of permissions tiers ([2ef38e4](https://github.com/Mearman/agent-permissions/commit/2ef38e4652e91d78b83cd95e1729f3cdc8b54297))

### Tests

* rewrite compat tests for unified rules, add CLI tests ([a220986](https://github.com/Mearman/agent-permissions/commit/a2209867c8afecaccacda72c9b04b67e66f0cd78))

## [4.0.0](https://github.com/Mearman/agent-permissions/compare/v3.0.6...v4.0.0) (2026-05-10)

### ⚠ BREAKING CHANGES

* PermissionPolicy now uses rules[] instead of permissions.allow/deny/ask.
The permissions field is still accepted by the schema (zero-translation migration preserved)
but the loader normalises it into rules on output.

- Schema: conditionalRule → Rule (pattern is optional, no longer conditional)
- Schema: PascalCase for both const and type (declaration merging)
- Evaluator: processes unified rules array, deny → ask → allow
- Loader: normalises permissions string arrays into Rule objects
- normaliseStringRule() exported for converting string rules to structured rules

### Features

* unify rules and permissions into single rules array ([d33ee13](https://github.com/Mearman/agent-permissions/commit/d33ee138065ba076abef644c86613d8c56d8bee1))

### Documentation

* rewrite README and examples for unified rules format ([96a08b2](https://github.com/Mearman/agent-permissions/commit/96a08b2bb29212ab4813778b4df4dea3867ea5b1))

### Chores

* regenerate JSON Schema from unified rules schema ([6ac886a](https://github.com/Mearman/agent-permissions/commit/6ac886a73c5281f740f2bd0f6267e04971d6069f))

## [3.0.6](https://github.com/Mearman/agent-permissions/compare/v3.0.5...v3.0.6) (2026-05-10)

### Documentation

* show rules in quick-start example, add unconditional rule example ([b5352d3](https://github.com/Mearman/agent-permissions/commit/b5352d343f619bc7cdded9e16f412e15f84c5bc1))

## [3.0.5](https://github.com/Mearman/agent-permissions/compare/v3.0.4...v3.0.5) (2026-05-10)

### Chores

* add LICENSE file, remove license section from README ([664f27e](https://github.com/Mearman/agent-permissions/commit/664f27e5b941f01be0bb4dca8b8bc184452d6e6b))

## [3.0.4](https://github.com/Mearman/agent-permissions/compare/v3.0.3...v3.0.4) (2026-05-10)

### Chores

* add commit-msg and pre-push husky hooks ([f3f2809](https://github.com/Mearman/agent-permissions/commit/f3f280994265b24f5c814d18f41783b1fc40b140))

## [3.0.3](https://github.com/Mearman/agent-permissions/compare/v3.0.2...v3.0.3) (2026-05-10)

### Bug Fixes

* align codecs with upstream agent source code ([d08a4a1](https://github.com/Mearman/agent-permissions/commit/d08a4a18793396ecabd8a0b3175f5271f79c64d7))
* use SDK imports for OpenCode v2 alignment ([9dc6c6d](https://github.com/Mearman/agent-permissions/commit/9dc6c6dbb972e238616ea09927d99363fd83fd28))

### Styles

* remove extra blank line in codecs.ts ([eea6a9f](https://github.com/Mearman/agent-permissions/commit/eea6a9f78d0dd0b69b1e99583e86b97b0ed238cd))

## [3.0.2](https://github.com/Mearman/agent-permissions/compare/v3.0.1...v3.0.2) (2026-05-10)

### Documentation

* add npm version, license, and CI badges ([9276865](https://github.com/Mearman/agent-permissions/commit/9276865d4d58fee6ce4de5ac67861dcfbcb6376d))
* fix codec API to use .decode()/.encode() ([dbd701e](https://github.com/Mearman/agent-permissions/commit/dbd701e76a7445577a31c91fff4244b5cec39a80))
* rewrite README for v3 — wildcard exports, evaluator, loader, escape sequences ([2775197](https://github.com/Mearman/agent-permissions/commit/27751972c8dd005bec1929263e5cc0c3a6630542))

## [3.0.1](https://github.com/Mearman/agent-permissions/compare/v3.0.0...v3.0.1) (2026-05-10)

### Bug Fixes

* escape sequence handling in rule parser ([d6b21ad](https://github.com/Mearman/agent-permissions/commit/d6b21adbd05f38d0c202a0e5bf010de1cbe79d55))

## [3.0.0](https://github.com/Mearman/agent-permissions/compare/v2.0.1...v3.0.0) (2026-05-10)

### ⚠ BREAKING CHANGES

* rule matching now follows Claude Code's three rule types:
  - Exact: Tool(command) — string equality
  - Prefix: Tool(prefix:*) — word-boundary enforced prefix match
  - Wildcard: Tool(pattern * middle *) — regex with .* for unescaped *

New features:
  - Escape sequences: \( \) \* \\ in rule content
  - Conditional rules (rules[]) with when.cwd and when.branch conditions
  - MCP server-level wildcards (mcp__*__delete*)
  - Domain patterns (domain:example.com)
  - Trailing * matches bare command (git * matches both git and git add)
  - matchPattern() for input-only matching (conditional rules)
  - 209 tests (189 existing + 20 new Claude Code syntax + conditional tests)

### Features

* rewrite evaluator with Claude Code rule syntax ([f9f0fad](https://github.com/Mearman/agent-permissions/commit/f9f0fadaaf072c665013882f4b5cba5307dfae72))

## [2.0.1](https://github.com/Mearman/agent-permissions/compare/v2.0.0...v2.0.1) (2026-05-10)

### Bug Fixes

* **ci:** remove prepublishOnly — CI validates before release ([d5d5a32](https://github.com/Mearman/agent-permissions/commit/d5d5a329f9b970f27b9e8e5b9b876fda0b6f90eb))

## [2.0.0](https://github.com/Mearman/agent-permissions/compare/v1.2.0...v2.0.0) (2026-05-10)

### ⚠ BREAKING CHANGES

* consumers must now import from specific subpaths:
  - `agent-perms/schema` — Zod schemas and types
  - `agent-perms/evaluate` — deny-first evaluator
  - `agent-perms/loader` — multi-layer policy loader
  - `agent-perms/compat/codecs` — bidirectional codecs
  - `agent-perms/compat/enums` — SDK-aligned enums

Wildcard export `./*` maps to `./dist/*.mjs` / `./dist/*.cjs`.
tsdown builds all source files as separate entry points.
No more barrel coupling — each module is independently importable.

### Features

* remove barrel index.ts, use wildcard package exports ([f072eaa](https://github.com/Mearman/agent-permissions/commit/f072eaa07e62fbdd31b419df0c1b341e7ffa0e0b))

## [1.2.0](https://github.com/Mearman/agent-permissions/compare/v1.1.0...v1.2.0) (2026-05-10)

### Features

* add test coverage with node --experimental-test-coverage ([3d2784e](https://github.com/Mearman/agent-permissions/commit/3d2784efbab42e94367a690bcad036c3ecb23f0d))

## [1.1.0](https://github.com/Mearman/agent-permissions/compare/v1.0.1...v1.1.0) (2026-05-10)

### Features

* add evaluate and loader modules ([75b4dee](https://github.com/Mearman/agent-permissions/commit/75b4dee31205b8cdadb8b5f1ac79c71c3afebb86))

## [1.0.1](https://github.com/Mearman/agent-permissions/compare/v1.0.0...v1.0.1) (2026-05-10)

### Chores

* bump version to 1.0.1 ([8cdd4ec](https://github.com/Mearman/agent-permissions/commit/8cdd4ec45d4fb3a3c34c4f4a611e10477b7221dd))

## 1.0.0 (2026-05-10)

### Features

* add bidirectional Zod codecs for Claude Code, OpenCode, Crush ([9232315](https://github.com/Mearman/agent-permissions/commit/9232315f4a7d555d2247b9f9ee366a7c5a7d90b3))
* add Claude Code compatibility tests (72 tests passing) ([81859c3](https://github.com/Mearman/agent-permissions/commit/81859c302107c35725889f56772fdc5f54cea187))
* add Codex (OpenAI) codec — TOML-native permission mapping ([c7a7a48](https://github.com/Mearman/agent-permissions/commit/c7a7a489f267fc5447a368160fd456f877ed9e4d))
* add sandbox, profiles, network, per-agent overrides to spec ([725667d](https://github.com/Mearman/agent-permissions/commit/725667d9db1f537d32067c58a3a79d0ba26edaac))
* **ci:** multi-registry publishing, single-package layout ([27bad51](https://github.com/Mearman/agent-permissions/commit/27bad51eb4e0befd6edb5f78197891e04c9fdc6b))
* **compat:** add OpenCode SDK alignment checks ([9b869da](https://github.com/Mearman/agent-permissions/commit/9b869dac76ea21c2ec0731675ae72d995098cddc))
* Zod schema with compiled JSON Schema, examples, and tests ([364df32](https://github.com/Mearman/agent-permissions/commit/364df32e764cbc2cd87323c067f9a6f4a45773b9))

### Bug Fixes

* accept defaultMode inside permissions for Claude Code compatibility ([62bbbd4](https://github.com/Mearman/agent-permissions/commit/62bbbd4e2b93c3323fa4a42d8399a1238ee78825))
* **ci:** OIDC publishing — no NPM_TOKEN, separate GitHub Packages job ([3f3eaa5](https://github.com/Mearman/agent-permissions/commit/3f3eaa5ec892fae49b56b759b54049e5878a1a37))
* **ci:** track .tool-versions for setup-node node-version-file ([0e1c06b](https://github.com/Mearman/agent-permissions/commit/0e1c06bcbebd48369be647e620a26a6cf2ff612e))

### Documentation

* add CLAUDE.md and AGENTS.md project guides for coding agents ([9ec163a](https://github.com/Mearman/agent-permissions/commit/9ec163a7cb8086af49d0b93044a827388d4d4ea8))
* add README with quick start, schema overview, codec usage, examples ([08cca87](https://github.com/Mearman/agent-permissions/commit/08cca87da8ca5642f4cf6df3913aa02aa5016408))
* symlink CLAUDE.md → AGENTS.md (single source of truth) ([94e0d19](https://github.com/Mearman/agent-permissions/commit/94e0d1951dafd5eeb7b7788fd708d45cd37bf8ab))
* symlink CLAUDE.md and AGENTS.md → README.md (single source of truth) ([8616302](https://github.com/Mearman/agent-permissions/commit/86163025d82b76fc98a235e0dcb957e162ed9f9c))

### Tests

* add comprehensive round-trip tests for all four codecs ([4288a6f](https://github.com/Mearman/agent-permissions/commit/4288a6fb5bcfd4ee625199c8908596ed4131bed6))

### Build

* add CI, linting, SDK alignment checks, and strict types ([462dc86](https://github.com/Mearman/agent-permissions/commit/462dc860c501950a7cb8948e2cc6dfffe98c4b15))
* fold schema compilation into tsdown plugin, remove build-schema.ts ([8ab65be](https://github.com/Mearman/agent-permissions/commit/8ab65beb0f0cfa2970824604ce044e2a8e226cad))
* migrate to node:test runner, drop vitest dependency ([53075fc](https://github.com/Mearman/agent-permissions/commit/53075fc2e41523bf744bb8cf9a31d96246b54743))
* switch to tsdown, dual ESM+CJS output, package.json for publishing ([b2a6536](https://github.com/Mearman/agent-permissions/commit/b2a6536356304fe57266eaeec665e50f91f78464))

### Chores

* add CLAUDE.md and AGENTS.md negation rules to .gitignore ([b2ebe46](https://github.com/Mearman/agent-permissions/commit/b2ebe461cd4e3ac0991c49f011174c395a26a1a5))
* set package name to agent-perms, repo to Mearman/agent-permissions-spec ([203f6b1](https://github.com/Mearman/agent-permissions/commit/203f6b1d4f30429814244e9e29fa495d9e155be3))
