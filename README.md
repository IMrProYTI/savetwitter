# savetwitter

`savetwitter` is a small Rust CLI for downloading images and video attachments from public X (formerly Twitter) posts. It accepts both `x.com` and `twitter.com` post links and includes a picker for posts with several attachments.

It uses the free public [FxTwitter status API](https://github.com/FxEmbed/FxEmbed/wiki/Status-Fetch-API), with no X developer account, API key, or paid service. FxTwitter is a third-party service and may change or rate limit its API. Private or unavailable posts cannot be downloaded.

## Install

Install the Rust toolchain, then build the release binary:

```sh
cargo install --path .
```

Or run it directly from this directory with `cargo run -- <post-url>`. The executable is named `savetwitter`.

On Arch Linux, build and install the package with `makepkg -si` from this directory.

## Usage

```sh
# Download a post's media; for multiple attachments, choose from the terminal picker
savetwitter 'https://x.com/user/status/1234567890123456789'

# Save every attachment to a directory
savetwitter 'https://x.com/user/status/1234567890123456789' --all --output downloads

# Download attachments 1 and 3, or a range
savetwitter 'https://x.com/user/status/1234567890123456789' --select 1,3
savetwitter 'https://x.com/user/status/1234567890123456789' --select 2-4

# Show the numbered attachment list without downloading
savetwitter 'https://x.com/user/status/1234567890123456789' --list

# Replace files with matching names
savetwitter 'https://x.com/user/status/1234567890123456789' --all --overwrite
```

Without `--all` or `--select`, a terminal session opens a multi-select picker when the post has more than one attachment. In a non-interactive session, it asks for comma-separated attachment numbers or `all`; if input is unavailable, use `--all` or `--select`. `--all` always downloads every attachment without asking. Files are named with the post ID and attachment number, such as `1234567890123456789_01.jpg`.

X serves animated GIF posts as MP4 video. When ffmpeg is available on `PATH`, the CLI automatically converts those attachments to `.gif`. Without ffmpeg, it saves the original source as `.mp4`. Videos are saved as `.mp4` either way.
