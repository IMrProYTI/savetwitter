use anyhow::{bail, Context, Result};
use clap::Parser;
use dialoguer::MultiSelect;
use futures_util::StreamExt;
use reqwest::{header, Client, Url};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{fs, io::AsyncWriteExt, process::Command};

#[derive(Debug, Parser)]
#[command(
    name = "savetwitter",
    version,
    about = "Download images, videos, and GIFs attached to a public X/Twitter post"
)]
struct Cli {
    /// X/Twitter post URL or numeric post ID
    post: String,

    /// Directory to save media into
    #[arg(short, long, default_value = ".")]
    output: PathBuf,

    /// Select attachments by 1-based number, for example: 1,3-4
    #[arg(short, long, conflicts_with = "all")]
    select: Option<String>,

    /// Download every attachment without prompting
    #[arg(short = 'a', long, conflicts_with = "select")]
    all: bool,

    /// Print the attachment list and exit
    #[arg(long, conflicts_with_all = ["all", "select"])]
    list: bool,

    /// Replace files that already exist
    #[arg(long)]
    overwrite: bool,
}

#[derive(Clone, Debug)]
struct MediaItem {
    index: usize,
    kind: String,
    url: String,
    extension: String,
    detail: String,
    is_gif: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let post_id = parse_post_id(&cli.post)?;
    let client = Client::builder()
        .user_agent("savetwitter/0.1.0 (Rust X media downloader)")
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .context("Could not create HTTP client")?;

    let post = fetch_post(&client, &post_id).await?;
    let media = extract_media(&post)?;
    if media.is_empty() {
        bail!("No downloadable media was found in post {post_id}");
    }

    print_media(&media);
    if cli.list {
        return Ok(());
    }

    let selected = select_media(&media, &cli)?;
    let has_gifs = selected.iter().any(|item| item.is_gif);
    let ffmpeg_available = has_gifs
        && Command::new("ffmpeg")
            .arg("-version")
            .output()
            .await
            .is_ok_and(|output| output.status.success());
    if has_gifs && !ffmpeg_available {
        eprintln!(
            "ffmpeg is unavailable; GIF attachments will be saved as their original MP4 files."
        );
    }
    fs::create_dir_all(&cli.output)
        .await
        .with_context(|| format!("Could not create output directory {}", cli.output.display()))?;

    for (position, item) in selected.iter().enumerate() {
        let extension = if item.is_gif && !ffmpeg_available {
            "mp4"
        } else {
            item.extension.as_str()
        };
        let filename = format!("{post_id}_{:02}.{extension}", item.index);
        let destination = cli.output.join(filename);
        if fs::try_exists(&destination).await? && !cli.overwrite {
            println!(
                "Skipping existing file {} (use --overwrite to replace it)",
                destination.display()
            );
            continue;
        }

        println!(
            "Downloading {}/{}: {}",
            position + 1,
            selected.len(),
            destination.display()
        );
        download_media(&client, item, &destination, cli.overwrite, ffmpeg_available).await?;
    }

    Ok(())
}

fn parse_post_id(input: &str) -> Result<String> {
    let value = input.trim();
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return normalize_id(value);
    }

    let url_text = if value.starts_with("https://") || value.starts_with("http://") {
        value.to_owned()
    } else {
        format!("https://{value}")
    };
    let url = Url::parse(&url_text).context("The post URL is not valid")?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if !matches!(
        host.as_str(),
        "x.com"
            | "www.x.com"
            | "mobile.x.com"
            | "twitter.com"
            | "www.twitter.com"
            | "mobile.twitter.com"
    ) {
        bail!("Expected a post URL on x.com or twitter.com");
    }

    let segments: Vec<_> = url
        .path_segments()
        .context("The post URL has no path")?
        .collect();
    for (index, segment) in segments.iter().enumerate() {
        if (*segment == "status" || *segment == "statuses") && index + 1 < segments.len() {
            return normalize_id(segments[index + 1]);
        }
    }
    bail!("Could not find a post ID in the URL")
}

fn normalize_id(value: &str) -> Result<String> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("Post ID must contain only digits");
    }
    let number: u64 = value
        .parse()
        .context("Post ID is outside the supported range")?;
    Ok(number.to_string())
}

async fn fetch_post(client: &Client, post_id: &str) -> Result<Value> {
    let endpoint = format!("https://api.fxtwitter.com/i/status/{post_id}");
    const MAX_ATTEMPTS: u32 = 3;

    for attempt in 0..MAX_ATTEMPTS {
        let response = client
            .get(&endpoint)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .context("Could not reach the FxTwitter API")?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status.is_server_error()
        {
            if attempt + 1 < MAX_ATTEMPTS {
                tokio::time::sleep(Duration::from_millis(300 * (1 << attempt))).await;
                continue;
            }
        }
        if !status.is_success() {
            bail!(
                "FxTwitter returned HTTP {status} after {MAX_ATTEMPTS} attempts while looking up post {post_id}"
            );
        }

        let envelope: Value = response
            .json()
            .await
            .context("FxTwitter returned a response that was not valid JSON")?;
        if let Some(code) = envelope.get("code").and_then(Value::as_u64) {
            if code != 200 {
                if matches!(code, 404 | 429 | 500..=599) && attempt + 1 < MAX_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(300 * (1 << attempt))).await;
                    continue;
                }
                let message = envelope
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown API error");
                bail!("FxTwitter could not retrieve post {post_id}: {message} (code {code})");
            }
        }

        return envelope
            .get("tweet")
            .or_else(|| envelope.get("status"))
            .cloned()
            .with_context(|| format!("FxTwitter response contained no post data for {post_id}"));
    }

    unreachable!("attempt loop always returns or reports an error")
}

fn extract_media(post: &Value) -> Result<Vec<MediaItem>> {
    let mut extracted = Vec::new();
    let Some(media) = post.get("media") else {
        return Ok(extracted);
    };

    // FxTwitter's `all` array keeps photos and videos in post order. Older
    // responses may provide only the separate photo and video arrays.
    let mut attachments: Vec<&Value> = Vec::new();
    if let Some(all) = media
        .get("all")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        attachments.extend(all.iter());
    } else {
        for field in ["photos", "videos"] {
            if let Some(items) = media.get(field).and_then(Value::as_array) {
                attachments.extend(items.iter());
            }
        }
    }

    for attachment in attachments {
        let media_type = attachment
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_gif = media_type == "gif";
        if media_type == "photo" {
            if let Some(url) = attachment.get("url").and_then(Value::as_str) {
                extracted.push(make_photo(url, attachment));
            }
        } else if media_type == "video" || is_gif {
            if let Some(url) = best_fxtwitter_video(attachment, is_gif) {
                extracted.push(MediaItem {
                    index: 0,
                    kind: if is_gif { "GIF" } else { "Video" }.to_owned(),
                    url,
                    extension: if is_gif { "gif" } else { "mp4" }.to_owned(),
                    detail: media_dimensions(attachment),
                    is_gif,
                });
            }
        }
    }

    let mut urls = BTreeSet::new();
    extracted.retain(|item| urls.insert(item.url.clone()));
    for (index, item) in extracted.iter_mut().enumerate() {
        item.index = index + 1;
    }
    Ok(extracted)
}

fn make_photo(raw_url: &str, media: &Value) -> MediaItem {
    let url = original_photo_url(raw_url);
    let extension = image_extension(&url, media.get("format").and_then(Value::as_str));
    MediaItem {
        index: 0,
        kind: "Photo".to_owned(),
        url,
        extension,
        detail: media_dimensions(media),
        is_gif: false,
    }
}

fn original_photo_url(raw_url: &str) -> String {
    let Ok(mut url) = Url::parse(raw_url) else {
        return raw_url.to_owned();
    };
    if url
        .host_str()
        .is_some_and(|host| host.ends_with("twimg.com"))
    {
        let parameters: Vec<_> = url
            .query_pairs()
            .filter(|(key, _)| key != "name")
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        let mut query = url.query_pairs_mut();
        query.clear();
        for (key, value) in parameters {
            query.append_pair(&key, &value);
        }
        query.append_pair("name", "orig");
        drop(query);
    }
    url.to_string()
}

fn image_extension(raw_url: &str, format_hint: Option<&str>) -> String {
    let Ok(url) = Url::parse(raw_url) else {
        return "jpg".to_owned();
    };
    let format = url
        .query_pairs()
        .find(|(key, _)| key == "format")
        .map(|(_, value)| value.to_ascii_lowercase())
        .or_else(|| format_hint.map(str::to_ascii_lowercase));
    let extension = format.or_else(|| {
        Path::new(url.path())
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
    });
    match extension.as_deref() {
        Some("jpeg") => "jpg".to_owned(),
        Some("jpg") => "jpg".to_owned(),
        Some("png") => "png".to_owned(),
        Some("webp") => "webp".to_owned(),
        Some("avif") => "avif".to_owned(),
        _ => "jpg".to_owned(),
    }
}

fn media_dimensions(media: &Value) -> String {
    let dimensions = media.get("original_info");
    let width = dimensions
        .and_then(|info| info.get("width"))
        .and_then(Value::as_u64)
        .or_else(|| media.get("width").and_then(Value::as_u64));
    let height = dimensions
        .and_then(|info| info.get("height"))
        .and_then(Value::as_u64)
        .or_else(|| media.get("height").and_then(Value::as_u64));
    match (width, height) {
        (Some(width), Some(height)) => format!("{width}×{height}"),
        _ => String::new(),
    }
}

fn best_fxtwitter_video(media: &Value, is_gif: bool) -> Option<String> {
    let variant = media
        .get("formats")
        .and_then(Value::as_array)
        .and_then(|formats| {
            formats
                .iter()
                .filter_map(|variant| {
                    let url = variant.get("url").and_then(Value::as_str)?;
                    let container = variant
                        .get("container")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if container != "mp4" && !url.contains(".mp4") {
                        return None;
                    }
                    let bitrate = variant.get("bitrate").and_then(Value::as_u64).unwrap_or(0);
                    Some((bitrate, url.to_owned()))
                })
                .max_by_key(|(bitrate, _)| *bitrate)
                .map(|(_, url)| url)
        });

    variant
        .or_else(|| {
            media
                .get("transcode_url")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            media
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| !is_gif || url.contains(".mp4"))
                .map(str::to_owned)
        })
}

fn print_media(media: &[MediaItem]) {
    println!("Found {} attachment(s):", media.len());
    for item in media {
        let detail = if item.detail.is_empty() {
            String::new()
        } else {
            format!(" · {}", item.detail)
        };
        println!("  {:>2}. {}{}", item.index, item.kind, detail);
    }
}

fn select_media(media: &[MediaItem], cli: &Cli) -> Result<Vec<MediaItem>> {
    if let Some(selection) = &cli.select {
        return parse_selection(selection, media);
    }
    if cli.all || media.len() == 1 {
        return Ok(media.to_vec());
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return select_media_from_stdin(media);
    }

    let options: Vec<_> = media
        .iter()
        .map(|item| {
            if item.detail.is_empty() {
                format!("{}", item.kind)
            } else {
                format!("{} · {}", item.kind, item.detail)
            }
        })
        .collect();
    let choices = MultiSelect::new()
        .with_prompt("Choose attachments (space toggles, enter downloads)")
        .items(&options)
        .interact()
        .context("Could not read attachment selection")?;
    if choices.is_empty() {
        bail!("No attachments selected");
    }
    Ok(choices
        .into_iter()
        .map(|index| media[index].clone())
        .collect())
}

fn select_media_from_stdin(media: &[MediaItem]) -> Result<Vec<MediaItem>> {
    print!("Choose attachments by number (for example 1,3-4), or type 'all': ");
    io::stdout()
        .flush()
        .context("Could not display selection prompt")?;

    let mut selection = String::new();
    let bytes_read = io::stdin()
        .read_line(&mut selection)
        .context("Could not read attachment selection")?;
    println!();
    if bytes_read == 0 {
        bail!("No input is available for the selection prompt; use --all or --select 1,3");
    }

    let selection = selection.trim();
    if selection.eq_ignore_ascii_case("all") {
        return Ok(media.to_vec());
    }
    parse_selection(selection, media)
}

fn parse_selection(selection: &str, media: &[MediaItem]) -> Result<Vec<MediaItem>> {
    let mut indices = BTreeSet::new();
    for part in selection
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        if let Some((start, end)) = part.split_once('-') {
            let start: usize = start.trim().parse().context("Invalid selection range")?;
            let end: usize = end.trim().parse().context("Invalid selection range")?;
            if start == 0 || end < start || end > media.len() {
                bail!("Selection range {part:?} is outside 1..={}", media.len());
            }
            indices.extend(start..=end);
        } else {
            let index: usize = part.parse().context("Invalid attachment number")?;
            if index == 0 || index > media.len() {
                bail!("Attachment number {index} is outside 1..={}", media.len());
            }
            indices.insert(index);
        }
    }
    if indices.is_empty() {
        bail!("No attachment numbers were selected");
    }
    Ok(indices
        .into_iter()
        .map(|index| media[index - 1].clone())
        .collect())
}

async fn download_media(
    client: &Client,
    item: &MediaItem,
    destination: &Path,
    overwrite: bool,
    convert_gif: bool,
) -> Result<()> {
    let response = client
        .get(&item.url)
        .header(header::REFERER, "https://x.com/")
        .send()
        .await
        .with_context(|| format!("Could not request {} attachment", item.kind))?;
    if !response.status().is_success() {
        bail!(
            "Media server returned HTTP {} for attachment {}",
            response.status(),
            item.index
        );
    }

    let downloaded = if item.is_gif && convert_gif {
        destination.with_extension("source.mp4")
    } else {
        destination.with_extension("part")
    };
    let result = write_response(response, &downloaded).await;
    if let Err(error) = result {
        let _ = fs::remove_file(&downloaded).await;
        return Err(error);
    }

    if item.is_gif && convert_gif {
        let converted = destination.with_extension("part.gif");
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&downloaded)
            .arg("-vf")
            .arg("fps=15,scale=720:-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse")
            .arg(&converted)
            .output()
            .await;
        let output = match output {
            Ok(output) => output,
            Err(error) => {
                let _ = fs::remove_file(&downloaded).await;
                let _ = fs::remove_file(&converted).await;
                return Err(error)
                    .context("GIF conversion needs ffmpeg installed and available on PATH");
            }
        };
        let _ = fs::remove_file(&downloaded).await;
        if !output.status.success() {
            let _ = fs::remove_file(&converted).await;
            let details = String::from_utf8_lossy(&output.stderr);
            bail!(
                "ffmpeg could not convert attachment {} to GIF: {}",
                item.index,
                details.trim()
            );
        }
        finalize_download(&converted, destination, overwrite).await?;
    } else {
        finalize_download(&downloaded, destination, overwrite).await?;
    }
    Ok(())
}

async fn finalize_download(temporary: &Path, destination: &Path, overwrite: bool) -> Result<()> {
    if fs::try_exists(destination).await? {
        if !overwrite {
            let _ = fs::remove_file(temporary).await;
            bail!("File already exists: {}", destination.display());
        }
        fs::remove_file(destination)
            .await
            .with_context(|| format!("Could not replace {}", destination.display()))?;
    }
    fs::rename(temporary, destination)
        .await
        .with_context(|| format!("Could not save {}", destination.display()))?;
    Ok(())
}

async fn write_response(response: reqwest::Response, path: &Path) -> Result<()> {
    let mut file = fs::File::create(path)
        .await
        .with_context(|| format!("Could not create temporary file {}", path.display()))?;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("Media download was interrupted")?;
        file.write_all(&chunk)
            .await
            .context("Could not write downloaded media")?;
    }
    file.flush()
        .await
        .context("Could not finish writing media")?;
    Ok(())
}
