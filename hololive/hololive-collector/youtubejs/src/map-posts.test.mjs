import assert from "node:assert/strict";
import test from "node:test";

import { mapPost, parseShortNumber, textOf, thumbnailsOf } from "./map-posts.mjs";

test("textOf reads YouTube.js Text-like objects", () => {
  assert.equal(textOf({ toString: () => "hello" }), "hello");
  assert.equal(textOf({ text: "from-text" }), "from-text");
  assert.equal(textOf(""), "");
});

test("parseShortNumber matches the Go scraper compact counts", () => {
  assert.equal(parseShortNumber("1.2K"), 1200);
  assert.equal(parseShortNumber("7"), 7);
  assert.equal(parseShortNumber("0"), 0);
  assert.equal(parseShortNumber("No"), 0);
  for (const [value, expected] of [["1.001K", 1001], ["1.2만", 12000], ["1.2万", 12000], ["1.2K likes", 1200], ["3.4M", 3400000], ["2B", 2000000000], ["1,234", 1234]]) {
    assert.equal(parseShortNumber(value), expected);
  }
  for (const value of ["", "unknown", "1,2 K", "1.2W", "1.2K junk", "-1", "9007199254740992"]) {
    assert.throws(() => parseShortNumber(value), { code: "parser_drift" });
  }
});

test("thumbnailsOf keeps https urls", () => {
  assert.deepEqual(
    thumbnailsOf([{ url: "https://img.test/a.jpg", width: 88, height: 88 }]),
    [{ url: "https://img.test/a.jpg", width: 88, height: 88 }],
  );
});

test("thumbnailsOf makes protocol-relative YouTube urls absolute", () => {
  assert.deepEqual(
    thumbnailsOf([{ url: "//yt3.googleusercontent.com/a.jpg", width: 88, height: 88 }]),
    [{ url: "https://yt3.googleusercontent.com/a.jpg", width: 88, height: 88 }],
  );
});

test("mapPost copies BackstagePost fields into the Go CommunityPost wire shape", () => {
  const mapped = mapPost({
    id: "post-1",
    author: {
      id: "UC_TEST",
      name: "Author",
      thumbnails: [{ url: "https://img.test/a.jpg", width: 88, height: 88 }],
    },
    content: { toString: () => "hello world" },
    published: { toString: () => "3 hours ago" },
    vote_count: { toString: () => "1.2K" },
    action_buttons: { reply_button: { text: "7" } },
    attachment: {
      type: "BackstageImage",
      image: [{ url: "https://img.test/p.jpg", width: 640, height: 360 }],
    },
  });
  assert.deepEqual(mapped, {
    postId: "post-1",
    upstreamPostId: "post-1",
    authorId: "UC_TEST",
    authorName: "Author",
    authorPhoto: [{ url: "https://img.test/a.jpg", width: 88, height: 88 }],
    contentText: "hello world",
    publishedText: "3 hours ago",
    likeCount: 1200,
    commentCount: 7,
    images: [{ url: "https://img.test/p.jpg", width: 640, height: 360 }],
    videoId: "",
  });
});

test("mapPost reads attached video ids", () => {
  const mapped = mapPost({
    id: "post-2",
    vote_count: "0",
    action_buttons: { reply_button: { text: "0" } },
    author: { id: "UC_TEST", name: "Author", thumbnails: [] },
    content: "clip",
    published: "now",
    attachment: { type: "Video", id: "vid-1" },
  });
  assert.equal(mapped.videoId, "vid-1");
});

test("mapPost drops posts without ids", () => {
  assert.equal(mapPost({ content: "no id" }), null);
});

test("mapPost keeps omitted count defaults and rejects an unrecognized supplied display", () => {
  const absent = mapPost({ id: "absent-counts" });
  assert.equal(absent.likeCount, 0);
  assert.equal(absent.commentCount, 0);
  assert.throws(() => mapPost({ id: "unknown-likes", vote_count: "1.2W" }), { code: "parser_drift" });
  assert.throws(() => mapPost({ id: "empty-likes", vote_count: "" }), { code: "parser_drift" });
  assert.throws(() => mapPost({ id: "unknown-comments", action_buttons: { reply_button: { text: "many" } } }), { code: "parser_drift" });
});
