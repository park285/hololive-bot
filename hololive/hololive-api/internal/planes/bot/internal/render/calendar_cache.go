package render

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"io"
	"sync"

	"github.com/kapu/hololive-shared/pkg/domain"
)

const (
	calendarImageCacheLimit    = 64
	calendarImageCacheMaxBytes = 32 << 20
)

type calendarPageKind string

const (
	calendarPageEmpty       calendarPageKind = "empty"
	calendarPageBirthday    calendarPageKind = "birthday"
	calendarPageAnniversary calendarPageKind = "anniversary"
)

type calendarCacheKey struct {
	month       int
	year        int
	kind        calendarPageKind
	theme       string
	entriesHash string
}

type calendarMonthScope struct {
	year  int
	month int
}

type imageCacheEntry[K comparable] struct {
	key        K
	pages      [][]byte
	sizeBytes  int
	generation uint64
	prev       *imageCacheEntry[K]
	next       *imageCacheEntry[K]
}

type ImageCacheStats struct {
	Hits           uint64
	Misses         uint64
	EvictionsCount uint64
	EvictionsBytes uint64
	StaleSkips     uint64
	Entries        int
	Bytes          int
}

func (s ImageCacheStats) HitRatio() float64 {
	total := s.Hits + s.Misses
	if total == 0 {
		return 0
	}

	return float64(s.Hits) / float64(total)
}

type imageCache[K comparable] struct {
	mu             sync.Mutex
	name           string
	limit          int
	maxBytes       int
	totalBytes     int
	entries        map[K]*imageCacheEntry[K]
	head           *imageCacheEntry[K]
	tail           *imageCacheEntry[K]
	hits           uint64
	misses         uint64
	evictionsCount uint64
	evictionsBytes uint64
	staleSkips     uint64
}

func newImageCache[K comparable](limit, maxBytes int, name string) *imageCache[K] {
	return &imageCache[K]{
		name:     name,
		limit:    limit,
		maxBytes: maxBytes,
		entries:  make(map[K]*imageCacheEntry[K]),
	}
}

func pagesByteSize(pages [][]byte) int {
	total := 0

	for _, page := range pages {
		total += len(page)
	}

	return total
}

func (c *imageCache[K]) has(key K) bool {
	return c.hasMode(key, true, renderPathRequest)
}

func (c *imageCache[K]) hasForPath(key K, path string) bool {
	return c.hasMode(key, true, path)
}

func (c *imageCache[K]) hasQuiet(key K) bool {
	return c.hasMode(key, false, "")
}

func (c *imageCache[K]) hasMode(key K, track bool, path string) bool {
	if c == nil {
		return false
	}

	c.mu.Lock()
	defer c.mu.Unlock()

	entry, ok := c.entries[key]
	if !ok {
		if track {
			c.misses++
			recordRenderCacheLookup(c.name, renderCacheTierMemory, path, renderCacheResultMiss)
		}

		return false
	}

	c.moveToFront(entry)

	if track {
		c.hits++
		recordRenderCacheLookup(c.name, renderCacheTierMemory, path, renderCacheResultHit)
	}

	return true
}

func (c *imageCache[K]) getPages(key K) ([][]byte, bool) {
	return c.getPagesForPath(key, renderPathRequest)
}

func (c *imageCache[K]) getPagesForPath(key K, path string) ([][]byte, bool) {
	pages, ok := c.getRawPagesMode(key, true, path)
	if !ok {
		return nil, false
	}

	return cloneSchedulePages(pages), true
}

func (c *imageCache[K]) getRawPagesQuiet(key K) ([][]byte, bool) {
	return c.getRawPagesMode(key, false, "")
}

func (c *imageCache[K]) getRawPagesMode(key K, track bool, path string) ([][]byte, bool) {
	if c == nil {
		return nil, false
	}

	c.mu.Lock()

	entry, ok := c.entries[key]
	if !ok {
		if track {
			c.misses++
		}

		c.mu.Unlock()

		if track {
			recordRenderCacheLookup(c.name, renderCacheTierMemory, path, renderCacheResultMiss)
		}

		return nil, false
	}

	c.moveToFront(entry)

	pages := entry.pages

	if track {
		c.hits++
	}

	c.mu.Unlock()

	if track {
		recordRenderCacheLookup(c.name, renderCacheTierMemory, path, renderCacheResultHit)
	}

	return pages, true
}

func (c *imageCache[K]) putPages(key K, pages [][]byte, generation uint64) bool {
	if c == nil || len(pages) == 0 || c.limit <= 0 {
		return false
	}

	size := pagesByteSize(pages)

	c.mu.Lock()
	defer c.mu.Unlock()

	if existing, ok := c.entries[key]; ok {
		return c.updateEntryLocked(existing, pages, size, generation)
	}

	if c.maxBytes > 0 && size > c.maxBytes {
		return false
	}

	entry := &imageCacheEntry[K]{
		key:        key,
		pages:      pages,
		sizeBytes:  size,
		generation: generation,
	}

	c.entries[key] = entry
	c.pushFront(entry)

	c.totalBytes += size
	c.evictOverflow()
	recordRenderCacheState(c.name, len(c.entries), c.totalBytes)

	return true
}

func (c *imageCache[K]) updateEntryLocked(existing *imageCacheEntry[K], pages [][]byte, size int, generation uint64) bool {
	if existing.generation > generation {
		c.staleSkips++
		recordRenderStaleSkip(c.name)

		return false
	}

	if c.maxBytes > 0 && size > c.maxBytes {
		c.removeEntry(existing)
		recordRenderCacheState(c.name, len(c.entries), c.totalBytes)

		return false
	}

	c.totalBytes -= existing.sizeBytes

	existing.pages = pages
	existing.sizeBytes = size
	existing.generation = generation

	c.totalBytes += size
	c.moveToFront(existing)
	c.evictOverflow()
	recordRenderCacheState(c.name, len(c.entries), c.totalBytes)

	return true
}

func (c *imageCache[K]) stats() ImageCacheStats {
	if c == nil {
		return ImageCacheStats{}
	}

	c.mu.Lock()
	defer c.mu.Unlock()

	return ImageCacheStats{
		Hits:           c.hits,
		Misses:         c.misses,
		EvictionsCount: c.evictionsCount,
		EvictionsBytes: c.evictionsBytes,
		StaleSkips:     c.staleSkips,
		Entries:        len(c.entries),
		Bytes:          c.totalBytes,
	}
}

func (c *imageCache[K]) pushFront(entry *imageCacheEntry[K]) {
	entry.prev = nil
	entry.next = c.head

	if c.head != nil {
		c.head.prev = entry
	} else {
		c.tail = entry
	}

	c.head = entry
}

func (c *imageCache[K]) moveToFront(entry *imageCacheEntry[K]) {
	if entry == c.head {
		return
	}

	c.unlink(entry)
	c.pushFront(entry)
}

func (c *imageCache[K]) unlink(entry *imageCacheEntry[K]) {
	if entry.prev != nil {
		entry.prev.next = entry.next
	} else {
		c.head = entry.next
	}

	if entry.next != nil {
		entry.next.prev = entry.prev
	} else {
		c.tail = entry.prev
	}

	entry.prev = nil
	entry.next = nil
}

func (c *imageCache[K]) removeEntry(entry *imageCacheEntry[K]) {
	c.unlink(entry)
	delete(c.entries, entry.key)

	c.totalBytes -= entry.sizeBytes
}

func (c *imageCache[K]) evictOverflow() {
	for c.tail != nil {
		overCount := c.limit > 0 && len(c.entries) > c.limit
		overBytes := c.maxBytes > 0 && c.totalBytes > c.maxBytes

		if !overCount && !overBytes {
			return
		}

		c.removeEntry(c.tail)

		if overBytes {
			c.evictionsBytes++
			recordRenderCacheEviction(c.name, renderEvictionBytes)
		} else {
			c.evictionsCount++
			recordRenderCacheEviction(c.name, renderEvictionCount)
		}
	}
}

func (r *CalendarCardRenderer) hasCachedAlbum(key calendarCacheKey) bool {
	if r == nil || r.cache == nil {
		return false
	}

	return r.cache.hasForPath(key, renderPathPrewarm)
}

func (r *CalendarCardRenderer) hasCachedAlbumQuiet(key calendarCacheKey) bool {
	if r == nil || r.cache == nil {
		return false
	}

	return r.cache.hasQuiet(key)
}

func (r *CalendarCardRenderer) cachedAlbum(key calendarCacheKey) ([][]byte, bool) {
	if r == nil || r.cache == nil {
		return nil, false
	}

	return r.cache.getPages(key)
}

func newCalendarCacheKey(month, year int, theme string, entries []domain.CalendarEntry) calendarCacheKey {
	return newCalendarPageCacheKey(month, year, calendarKindForEntries(entries), theme, entries)
}

func newCalendarPageCacheKey(month, year int, kind calendarPageKind, theme string, entries []domain.CalendarEntry) calendarCacheKey {
	return calendarCacheKey{
		month:       month,
		year:        year,
		kind:        kind,
		theme:       normalizeCalendarTheme(theme),
		entriesHash: hashCalendarEntries(month, year, kind, entries),
	}
}

func calendarKindForEntries(entries []domain.CalendarEntry) calendarPageKind {
	if len(entries) == 0 {
		return calendarPageEmpty
	}

	for _, e := range entries {
		if e.Kind == domain.CelebrationKindBirthday {
			return calendarPageBirthday
		}
	}

	return calendarPageAnniversary
}

func hashCalendarEntries(month, year int, kind calendarPageKind, entries []domain.CalendarEntry) string {
	hash := sha256.New()
	writeCacheInt(hash, year)
	writeCacheInt(hash, month)
	writeCacheString(hash, string(kind))
	writeCacheInt(hash, len(entries))

	for _, entry := range entries {
		writeCacheInt(hash, entry.Day)
		writeCacheString(hash, string(entry.Kind))
		writeCacheInt(hash, entry.Ordinal)
		writeMemberCacheHash(hash, entry.Member)
	}

	return hex.EncodeToString(hash.Sum(nil))
}

func writeMemberCacheHash(w io.Writer, member *domain.Member) {
	if member == nil {
		writeCacheString(w, "<nil>")

		return
	}

	writeCacheInt(w, member.ID)
	writeCacheString(w, member.ChannelID)
	writeCacheString(w, member.Name)
	writeCacheString(w, member.NameKo)
	writeCacheString(w, member.ShortKoreanName)
	writeCacheString(w, member.Photo)
	writeCacheInt(w, len(member.Units))

	for _, unit := range member.Units {
		writeCacheString(w, unit)
	}
}

func writeCacheInt(w io.Writer, value int) {
	var buf [8]byte

	binary.BigEndian.PutUint64(buf[:], cacheUint64(value))

	if _, err := w.Write(buf[:]); err != nil {
		return
	}
}

func writeCacheString(w io.Writer, value string) {
	writeCacheInt(w, len(value))

	if _, err := io.WriteString(w, value); err != nil {
		return
	}
}

func cacheUint64(value int) uint64 {
	if value < 0 {
		return 0
	}

	return uint64(value)
}
