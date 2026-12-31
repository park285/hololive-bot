// @ts-check

import { hasRFC3339Shape, isCalendarRFC3339 } from "./rfc3339.mjs";

export const epochSecondsPattern = /^[1-9]\d*$/;

/** @param {string} videoId */
export function playerPayload(videoId) {
  return { videoId, racyCheckOk: true, contentCheckOk: true, parse: false };
}

/**
 * @param {unknown} value
 * @returns {string | undefined}
 */
export function parseRFC3339Timestamp(value) {
  if (typeof value !== "string" || !isCalendarRFC3339(value)) {
    return undefined;
  }
  const parsed = Date.parse(value);
  if (!Number.isFinite(parsed)) {
    return undefined;
  }
  return new Date(parsed).toISOString();
}

/**
 * @param {unknown} value
 * @returns {string | undefined}
 */
export function parseEpochSecondsTimestamp(value) {
  if (typeof value !== "string" || !epochSecondsPattern.test(value)) {
    return undefined;
  }
  const seconds = Number(value);
  const milliseconds = seconds * 1000;
  if (!Number.isSafeInteger(seconds) || !Number.isSafeInteger(milliseconds)) {
    return undefined;
  }
  const parsed = new Date(milliseconds);
  if (!Number.isFinite(parsed.getTime())) {
    return undefined;
  }
  const normalized = parsed.toISOString();
  return hasRFC3339Shape(normalized) ? normalized : undefined;
}
