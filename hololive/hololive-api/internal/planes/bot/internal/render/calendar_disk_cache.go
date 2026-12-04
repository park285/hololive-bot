package render

import (
	"bytes"
	"cmp"
	"context"
	"crypto/sha256"
	"fmt"
	"time"
)

const (
	calendarImageCacheVersion = "v9"
	calendarImageCacheTTL     = 30 * 24 * time.Hour
)

func (r *CalendarCardRenderer) sharedCachedAlbum(ctx context.Context, key calendarCacheKey) ([][]byte, bool) {
	pages, ok := r.sharedCachedAlbumPages(ctx, key, renderPathRequest)
	if !ok {
		return nil, false
	}

	return cloneSchedulePages(pages), true
}

func (r *CalendarCardRenderer) sharedCachedAlbumPages(ctx context.Context, key calendarCacheKey, path string) ([][]byte, bool) {
	if r == nil || r.sharedCache.store == nil {
		return nil, false
	}

	hash := sha256.Sum256([]byte(key.entriesHash))
	record, ok := r.sharedCache.read(ctx, calendarAlbumCacheKey(key))

	if !ok || len(record) <= len(hash) || !bytes.Equal(record[:len(hash)], hash[:]) {
		recordRenderCacheLookup(renderCacheCalendar, renderCacheTierShared, path, renderCacheResultMiss)

		return nil, false
	}

	body := record[len(hash):]
	pages, valid := decodeSchedulePages(body)

	if !valid {
		recordRenderCacheLookup(renderCacheCalendar, renderCacheTierShared, path, renderCacheResultMiss)

		return nil, false
	}

	recordRenderCacheLookup(renderCacheCalendar, renderCacheTierShared, path, renderCacheResultHit)

	return pages, true
}

func (r *CalendarCardRenderer) storeSharedCachedAlbum(ctx context.Context, key calendarCacheKey, pages [][]byte) {
	if r == nil {
		return
	}

	hash := sha256.Sum256([]byte(key.entriesHash))
	if record := encodeSchedulePages(hash, pages); record != nil {
		r.sharedCache.write(ctx, calendarAlbumCacheKey(key), record)
	}
}

func calendarAlbumCacheKey(key calendarCacheKey) string {
	kind := cmp.Or(string(key.kind), string(calendarPageEmpty))
	theme := cmp.Or(key.theme, CalendarThemePrismDaylight)

	return fmt.Sprintf("bot:calendar:album:%s:%04d-%02d:%s:%s", calendarImageCacheVersion, key.year, key.month, kind, theme)
}
