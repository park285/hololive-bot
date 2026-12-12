import { readUpstream } from "./upstream-errors.mjs";

export function textOf(value) {
  if (value == null) {
    return "";
  }
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number" && Number.isFinite(value)) {
    return String(value);
  }
  if (typeof value.text === "string") {
    return value.text;
  }
  if (typeof value.toString === "function" && value.toString !== Object.prototype.toString) {
    const rendered = readUpstream(() => value.toString());
    if (typeof rendered !== "string") {
      const error = new Error("upstream text renderer did not return a string");
      error.code = "parser_drift";
      throw error;
    }
    if (rendered && rendered !== "[object Object]") {
      return rendered;
    }
  }
  return "";
}

export function parseShortNumber(text) {
  const value = String(text ?? "").trim();
  if (/^No(?: (?:likes?|comments?))?$/.test(value)) return 0;
  const match = /^(\d+|\d{1,3}(?:,\d{3})+)(?:\.(\d+))?\s*([KMB만万억億]?)(?:\s+(?:likes?|comments?))?$/.exec(value);
  if (match != null) {
    const powers = { "": 0, K: 3, M: 6, B: 9, 만: 4, 万: 4, 억: 8, 億: 8 };
    const fraction = match[2] ?? "";
    const power = powers[match[3]];
    const whole = match[1].replaceAll(",", "");
    const digits = (whole + fraction.padEnd(power, "0")).slice(0, whole.length + power);
    const count = Number(digits);
    if (Number.isSafeInteger(count)) return count;
  }
  throw Object.assign(new Error("unrecognized upstream count"), { code: "parser_drift", failureClass: "DATA_CONTRACT" });
}

export function thumbnailsOf(value) {
  const rows = Array.isArray(value)
    ? value
    : Array.isArray(value?.thumbnails)
      ? value.thumbnails
      : [];
  const mapped = [];
  for (const row of rows) {
    const rawUrl = textOf(row?.url).trim();
    if (rawUrl === "") {
      continue;
    }
    const url = rawUrl.startsWith("//") ? `https:${rawUrl}` : rawUrl;
    mapped.push({
      url,
      width: toDimension(row?.width),
      height: toDimension(row?.height),
    });
  }
  return mapped;
}

function toDimension(value) {
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed < 0) {
    return 0;
  }
  return Math.trunc(parsed);
}

export function mapPost(post) {
  if (post == null) {
    return null;
  }
  const postId = textOf(post.id).trim();
  if (postId === "") {
    return null;
  }
  const attachment = mapAttachment(post.attachment);
  return {
    postId,
    upstreamPostId: postId,
    authorId: textOf(post.author?.id).trim(),
    authorName: textOf(post.author?.name).trim(),
    authorPhoto: thumbnailsOf(post.author?.thumbnails),
    contentText: textOf(post.content),
    publishedText: textOf(post.published),
    likeCount: post.vote_count == null ? 0 : parseShortNumber(textOf(post.vote_count)),
    commentCount: post.action_buttons?.reply_button?.text == null
      ? 0
      : parseShortNumber(textOf(post.action_buttons.reply_button.text)),
    images: attachment.images,
    videoId: attachment.videoId,
  };
}

function mapAttachment(attachment) {
  if (attachment == null) {
    return { images: [], videoId: "" };
  }
  const type = textOf(attachment.type || attachment.constructor?.type);
  const videoId = textOf(
    attachment.video_id || (type === "Video" || type === "CompactVideo" ? attachment.id : ""),
  ).trim();
  const images = type === "PostMultiImage"
    ? attachment.images.flatMap((image) => thumbnailsOf(image.image))
    : thumbnailsOf(attachment.image || attachment.images || attachment.thumbnails);
  return { images, videoId };
}
