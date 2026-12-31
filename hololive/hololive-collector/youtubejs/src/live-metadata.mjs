import { runUpstream } from "./upstream-errors.mjs";
import {
  epochSecondsPattern,
  parseEpochSecondsTimestamp,
  parseRFC3339Timestamp,
  playerPayload,
} from "./player-common.mjs";
import { isRecord } from "./rpc-validation-primitives.mjs";

export { epochSecondsPattern };

export async function fetchLiveMetadata(innertube, videoId) {
  const id = String(videoId ?? "").trim();
  if (id === "") {
    throw parserDrift("player metadata video id is required");
  }
  if (innertube == null || typeof innertube.actions?.execute !== "function") {
    throw parserDrift("raw player metadata lookup is unavailable");
  }

  const response = await runUpstream(() => innertube.actions.execute("/player", playerPayload(id)));
  if (!isRecord(response)) {
    throw parserDrift("raw player response is not an object");
  }
  if (typeof response.success !== "boolean") {
    throw parserDrift("raw player response success flag is missing");
  }
  if (typeof response.status_code !== "number" || !Number.isSafeInteger(response.status_code) || response.status_code < 100 || response.status_code > 599) {
    throw parserDrift("raw player response status is invalid");
  }
  if (!response.success) {
    throw new PlayerHTTPError(response.status_code);
  }
  if (response.status_code !== 200) {
    throw parserDrift("successful raw player response has an invalid status");
  }

  return parseRawLiveMetadata(response.data, id);
}

export function parseRawLiveMetadata(raw, expectedVideoId) {
  if (!isRecord(raw)) {
    throw parserDrift("raw player data is not an object");
  }
  const details = raw.videoDetails;
  if (!isRecord(details)) {
    throw parserDrift("raw player videoDetails is missing");
  }
  if (details.videoId !== expectedVideoId) {
    throw parserDrift("raw player video identity does not match the request");
  }

  const isLive = optionalBoolean(details, "isLive");
  const isUpcoming = optionalBoolean(details, "isUpcoming");
  const isLiveContent = optionalBoolean(details, "isLiveContent");
  if (isLive === true && isUpcoming === true) {
    throw parserDrift("raw player live state is contradictory");
  }

  let startTimestamp;
  if (raw.microformat != null) {
    if (!isRecord(raw.microformat)) {
      throw parserDrift("raw player microformat is not an object");
    }
    const renderer = raw.microformat.playerMicroformatRenderer;
    if (renderer != null) {
      if (!isRecord(renderer)) {
        throw parserDrift("raw player microformat renderer is not an object");
      }
      const liveDetails = renderer.liveBroadcastDetails;
      if (liveDetails != null) {
        if (!isRecord(liveDetails)) {
          throw parserDrift("raw player liveBroadcastDetails is not an object");
        }
        if (Object.hasOwn(liveDetails, "startTimestamp")) {
          startTimestamp = normalizedRFC3339(liveDetails.startTimestamp);
        }
      }
    }
  }

  const offlineSlateTimestamp = offlineSlateStartTimestamp(raw.playabilityStatus, expectedVideoId);
  if (startTimestamp != null && offlineSlateTimestamp != null && startTimestamp !== offlineSlateTimestamp) {
    throw parserDrift("raw player schedule timestamps are contradictory");
  }
  startTimestamp ??= offlineSlateTimestamp;

  return {
    ...(isLive == null ? {} : { isLive }),
    ...(isUpcoming == null ? {} : { isUpcoming }),
    ...(isLiveContent == null ? {} : { isLiveContent }),
    ...(startTimestamp == null ? {} : { startTimestamp }),
    ...(startTimestamp == null && isUpcoming === true && isLiveContent === true && hasPaidAccessRestriction(raw.playabilityStatus)
      ? { scheduleUnavailableReason: "access_restricted" }
      : {}),
  };
}

function hasPaidAccessRestriction(playabilityStatus) {
  if (playabilityStatus?.status !== "UNPLAYABLE" || playabilityStatus.errorScreen == null) {
    return false;
  }
  const screen = playabilityStatus.errorScreen;
  if (!isRecord(screen)) {
    throw parserDrift("raw player errorScreen is not an object");
  }
  if (!Object.hasOwn(screen, "playerLegacyDesktopYpcOfferRenderer")) {
    return false;
  }
  if (!isRecord(screen.playerLegacyDesktopYpcOfferRenderer)) {
    throw parserDrift("raw player paid offer renderer is not an object");
  }
  return true;
}

function offlineSlateStartTimestamp(playabilityStatus, expectedVideoId) {
  if (playabilityStatus == null) {
    return undefined;
  }
  if (!isRecord(playabilityStatus)) {
    throw parserDrift("raw player playabilityStatus is not an object");
  }
  const streamability = playabilityStatus.liveStreamability;
  if (streamability == null) {
    return undefined;
  }
  if (!isRecord(streamability)) {
    throw parserDrift("raw player liveStreamability is not an object");
  }
  const renderer = streamability.liveStreamabilityRenderer;
  if (renderer == null) {
    return undefined;
  }
  if (!isRecord(renderer)) {
    throw parserDrift("raw player liveStreamabilityRenderer is not an object");
  }
  if (Object.hasOwn(renderer, "videoId") && renderer.videoId !== expectedVideoId) {
    throw parserDrift("raw player offline slate video identity does not match the request");
  }
  const offlineSlate = renderer.offlineSlate;
  if (offlineSlate == null) {
    return undefined;
  }
  if (!isRecord(offlineSlate)) {
    throw parserDrift("raw player offlineSlate is not an object");
  }
  const slateRenderer = offlineSlate.liveStreamOfflineSlateRenderer;
  if (slateRenderer == null) {
    return undefined;
  }
  if (!isRecord(slateRenderer)) {
    throw parserDrift("raw player liveStreamOfflineSlateRenderer is not an object");
  }
  if (!Object.hasOwn(slateRenderer, "scheduledStartTime")) {
    return undefined;
  }
  return normalizedEpochSeconds(slateRenderer.scheduledStartTime);
}

function optionalBoolean(record, key) {
  if (!Object.hasOwn(record, key)) {
    return undefined;
  }
  if (typeof record[key] !== "boolean") {
    throw parserDrift(`raw player ${key} is not boolean`);
  }
  return record[key];
}

function normalizedRFC3339(value) {
  const normalized = parseRFC3339Timestamp(value);
  if (normalized === undefined) {
    throw parserDrift("raw player startTimestamp is not RFC3339");
  }
  return normalized;
}

function normalizedEpochSeconds(value) {
  const normalized = parseEpochSecondsTimestamp(value);
  if (normalized === undefined) {
    throw parserDrift("raw player scheduledStartTime is not epoch seconds");
  }
  return normalized;
}

function parserDrift(message) {
  const error = new Error(message);
  error.code = "parser_drift";
  return error;
}

class PlayerHTTPError extends Error {
  constructor(status) {
    super(`raw player request failed with status code ${status}`);
    this.status = status;
  }
}
