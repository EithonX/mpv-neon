# Provider contract fixtures

These are synthetic responses with fictitious identifiers, release names, and caption text. No credentials, downloaded subtitles, or live requests are used. The parser tests load them with `include_str!` on every workspace test run.

Contract references (checked December 2026):

- [Gestdown API surface](https://github.com/Belphemur/AddictedProxy/blob/dev/docs/api-surface.md): title search, regular base62 identifiers, episode envelope and subtitle rows. Composite season-pack IDs are intentionally unsupported.
- [Stremio subtitle response](https://github.com/Stremio/stremio-addon-sdk/blob/master/docs/api/responses/subtitles.md) and [request](https://github.com/Stremio/stremio-addon-sdk/blob/master/docs/api/requests/defineSubtitlesHandler.md): the video ID scopes the request; subtitle objects need not expose season/episode fields. Cinemeta and OpenSubtitles add-on extension fields are modeled separately in the fixture, not assumed to be universal protocol fields.
- [OpenSubtitles API reference](https://ai.opensubtitles.com/api-docs): search metadata and per-file download identifiers.
- [SubDL developer API](https://subdl.com/developers): title identity and individual files from subtitle packs.

The Jikan public API was [discontinued October 1, 2026](https://github.com/jikan-me/jikan-rest/issues/613); Neon no longer includes its title lookup client or parser.

The fixtures assert identity, filtering, action selection, and bounded SRT storage; they do not claim live service availability or subtitle timing accuracy.
