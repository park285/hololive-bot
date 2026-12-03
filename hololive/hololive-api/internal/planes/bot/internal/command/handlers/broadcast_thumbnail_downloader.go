package handlers

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"mime"
	"net/http"
	"net/url"
	"path"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/park285/shared-go/v2/pkg/httputil"
	"github.com/park285/shared-go/v2/pkg/netguard"
	"github.com/park285/shared-go/v2/pkg/panicguard"
	"golang.org/x/sync/singleflight"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/imagehost"
	"github.com/kapu/hololive-shared/pkg/panicscope"
	"github.com/kapu/hololive-shared/pkg/service/shortlink"
)

type cachedThumbnail struct {
	data        []byte
	contentType string
	expiresAt   time.Time
}

type broadcastThumbnailCache struct {
	mu         sync.Mutex
	limit      int
	maxBytes   int
	ttl        time.Duration
	totalBytes int
	entries    map[string]cachedThumbnail
	order      []string
	now        func() time.Time
}

func newBroadcastThumbnailCache(limit, maxBytes int, ttl time.Duration) *broadcastThumbnailCache {
	return &broadcastThumbnailCache{
		limit:    limit,
		maxBytes: maxBytes,
		ttl:      ttl,
		entries:  make(map[string]cachedThumbnail, limit),
		now:      time.Now,
	}
}

func (c *broadcastThumbnailCache) get(key string) ([]byte, string, bool) {
	if c == nil {
		return nil, "", false
	}

	c.mu.Lock()
	defer c.mu.Unlock()

	entry, ok := c.entries[key]
	if !ok {
		return nil, "", false
	}

	if !c.currentTime().Before(entry.expiresAt) {
		c.deleteLocked(key)

		return nil, "", false
	}

	c.touchLocked(key)

	return bytes.Clone(entry.data), entry.contentType, true
}

func (c *broadcastThumbnailCache) put(key string, data []byte, contentType string) {
	if c == nil || len(data) == 0 || len(data) > broadcastThumbnailCacheEntryMaxBytes || len(data) > c.maxBytes {
		return
	}

	stored := bytes.Clone(data)

	c.mu.Lock()
	defer c.mu.Unlock()

	if prev, ok := c.entries[key]; ok {
		c.totalBytes -= len(prev.data)
		c.touchLocked(key)
	} else {
		c.order = append(c.order, key)
	}

	c.entries[key] = cachedThumbnail{
		data:        stored,
		contentType: contentType,
		expiresAt:   c.currentTime().Add(c.ttl),
	}

	c.totalBytes += len(stored)

	for (len(c.order) > c.limit || c.totalBytes > c.maxBytes) && len(c.order) > 0 {
		c.deleteLocked(c.order[0])
	}
}

func (c *broadcastThumbnailCache) touchLocked(key string) {
	if idx := slices.Index(c.order, key); idx >= 0 {
		c.order = append(slices.Delete(c.order, idx, idx+1), key)
	}
}

func (c *broadcastThumbnailCache) deleteLocked(key string) {
	if entry, ok := c.entries[key]; ok {
		c.totalBytes -= len(entry.data)
		delete(c.entries, key)
	}

	if idx := slices.Index(c.order, key); idx >= 0 {
		c.order = slices.Delete(c.order, idx, idx+1)
	}
}

func (c *broadcastThumbnailCache) currentTime() time.Time {
	if c != nil && c.now != nil {
		return c.now()
	}

	return time.Now()
}

type downloadedThumbnail struct {
	data        []byte
	contentType string
}

type youTubeThumbnailDownloader struct {
	client  *http.Client
	cache   *broadcastThumbnailCache
	flights singleflight.Group
}

const (
	maxBroadcastThumbnailBytes           = 12 << 20
	broadcastThumbnailCacheLimit         = 64
	broadcastThumbnailCacheMaxBytes      = 16 << 20
	broadcastThumbnailCacheEntryMaxBytes = 4 << 20
	broadcastThumbnailCacheTTL           = time.Hour
	broadcastThumbnailFlightTimeout      = 15 * time.Second
)

var errThumbnailStatusNotFound = errors.New("thumbnail status 404")

func NewYouTubeThumbnailDownloader(client *http.Client) handlercore.BroadcastThumbnailDownloader {
	if client == nil {
		policy := netguard.Policy{
			Timeout:      5 * time.Second,
			AllowHost:    imagehost.ThumbnailHosts.AllowsHost,
			AllowedPorts: []string{"443"},
			Schemes:      []string{"https"},
		}

		client = netguard.GuardedClient(&http.Client{Timeout: 10 * time.Second}, policy)
		client.CheckRedirect = netguard.RedirectPolicy(netguard.RedirectConfig{Policy: policy, MaxRedirects: 3})
	}

	return &youTubeThumbnailDownloader{
		client: client,
		cache:  newBroadcastThumbnailCache(broadcastThumbnailCacheLimit, broadcastThumbnailCacheMaxBytes, broadcastThumbnailCacheTTL),
	}
}

func (d *youTubeThumbnailDownloader) Download(ctx context.Context, entry *handlercore.BroadcastHistoryEntry) (image []byte, contentType string, err error) {
	if d == nil || d.client == nil {
		return nil, "", errors.New("thumbnail downloader not configured")
	}

	if entry == nil {
		return nil, "", errors.New("broadcast history entry is required")
	}

	if err := ctx.Err(); err != nil {
		return nil, "", fmt.Errorf("download thumbnail: %w", err)
	}

	target := *entry

	target.VideoID = strings.TrimSpace(target.VideoID)
	target.ThumbnailURL = strings.TrimSpace(target.ThumbnailURL)

	if !validYouTubeVideoID(target.VideoID) {
		return nil, "", fmt.Errorf("invalid youtube video id: %q", target.VideoID)
	}

	if d.cache == nil {
		return d.downloadUncached(ctx, &target)
	}

	return d.downloadCached(ctx, target.VideoID+"\x00"+target.ThumbnailURL, &target)
}

func (d *youTubeThumbnailDownloader) downloadCached(ctx context.Context, cacheKey string, target *handlercore.BroadcastHistoryEntry) ([]byte, string, error) {
	if cached, cachedType, ok := d.cache.get(cacheKey); ok {
		return cached, cachedType, nil
	}

	resultCh := d.flights.DoChan(cacheKey, func() (any, error) {
		return d.runSharedDownload(ctx, cacheKey, target)
	})

	var result singleflight.Result

	select {
	case <-ctx.Done():
		return nil, "", fmt.Errorf("wait for thumbnail download: %w", ctx.Err())
	case result = <-resultCh:
	}

	if err := ctx.Err(); err != nil {
		return nil, "", fmt.Errorf("download thumbnail: %w", err)
	}

	if result.Err != nil {
		return nil, "", result.Err
	}

	downloaded, ok := result.Val.(downloadedThumbnail)
	if !ok {
		return nil, "", fmt.Errorf("thumbnail download returned %T", result.Val)
	}

	return bytes.Clone(downloaded.data), downloaded.contentType, nil
}

func (d *youTubeThumbnailDownloader) runSharedDownload(ctx context.Context, cacheKey string, target *handlercore.BroadcastHistoryEntry) (any, error) {
	var result downloadedThumbnail

	err := panicguard.RunE(slog.Default(), panicscope.BackgroundTask, "broadcast-thumbnail-download", func() error {
		if cached, cachedType, ok := d.cache.get(cacheKey); ok {
			result = downloadedThumbnail{data: cached, contentType: cachedType}

			return nil
		}

		flightCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), broadcastThumbnailFlightTimeout)
		defer cancel()

		data, ct, dlErr := d.downloadUncached(flightCtx, target)
		if dlErr != nil {
			return dlErr
		}

		d.cache.put(cacheKey, data, ct)

		result = downloadedThumbnail{data: data, contentType: ct}

		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("run shared thumbnail download: %w", err)
	}

	return result, nil
}

func (d *youTubeThumbnailDownloader) downloadUncached(ctx context.Context, target *handlercore.BroadcastHistoryEntry) (image []byte, contentType string, err error) {
	var lastErr error

	allNotFound := true

	for _, candidate := range broadcastThumbnailCandidates(target) {
		image, contentType, err := d.downloadCandidate(ctx, candidate)
		if err == nil {
			return image, contentType, nil
		}

		lastErr = err
		allNotFound = allNotFound && errors.Is(err, errThumbnailStatusNotFound)
	}

	if lastErr == nil {
		return nil, "", errors.New("no thumbnail candidates")
	}

	if allNotFound {
		return nil, "", fmt.Errorf("%w: %w", handlercore.ErrBroadcastThumbnailNotFound, lastErr)
	}

	return nil, "", lastErr
}

func (d *youTubeThumbnailDownloader) downloadCandidate(ctx context.Context, rawURL string) (image []byte, contentType string, err error) {
	out1, out2, err := d.requestThumbnail(ctx, rawURL)
	if err != nil {
		return out1, out2, fmt.Errorf("request thumbnail: %w", err)
	}

	return out1, out2, nil
}

func (d *youTubeThumbnailDownloader) requestThumbnail(ctx context.Context, rawURL string) (image []byte, contentType string, err error) {
	if validateErr := imagehost.ThumbnailHosts.ValidateURL(rawURL); validateErr != nil {
		return nil, "", fmt.Errorf("validate URL: %w", validateErr)
	}

	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rawURL, http.NoBody)
	if err != nil {
		return nil, "", fmt.Errorf("create thumbnail request: %w", err)
	}

	resp, err := d.client.Do(req)
	if err != nil {
		return nil, "", fmt.Errorf("request thumbnail: %w", err)
	}

	bodyReader, err := thumbnailResponseBody(resp)
	if err != nil {
		return nil, "", fmt.Errorf("thumbnail response body: %w", err)
	}

	defer func() {
		if closeErr := resp.Body.Close(); closeErr != nil && err == nil {
			err = fmt.Errorf("close thumbnail body: %w", closeErr)
		}
	}()

	out1, out2, err := decodeThumbnailResponse(resp, bodyReader)
	if err != nil {
		return out1, out2, fmt.Errorf("decode thumbnail response: %w", err)
	}

	return out1, out2, nil
}

func decodeThumbnailResponse(resp *http.Response, bodyReader io.Reader) (image []byte, contentType string, err error) {
	contentType, err = validateThumbnailResponse(resp)
	if err != nil {
		return nil, "", fmt.Errorf("validate thumbnail response: %w", err)
	}

	body, err := readBroadcastThumbnailBody(bodyReader)
	if err != nil {
		return nil, "", fmt.Errorf("read broadcast thumbnail body: %w", err)
	}

	return body, contentType, nil
}

func thumbnailResponseBody(resp *http.Response) (io.ReadCloser, error) {
	if resp == nil {
		return nil, errors.New("thumbnail response is nil")
	}

	if resp.Body == nil {
		return nil, errors.New("thumbnail response body is nil")
	}

	return resp.Body, nil
}

func validateThumbnailResponse(resp *http.Response) (string, error) {
	if resp == nil {
		return "", errors.New("thumbnail response is nil")
	}

	if resp.StatusCode == http.StatusNotFound {
		return "", errThumbnailStatusNotFound
	}

	if resp.StatusCode < http.StatusOK || resp.StatusCode >= http.StatusMultipleChoices {
		return "", fmt.Errorf("thumbnail status %d", resp.StatusCode)
	}

	contentType := normalizeThumbnailContentType(resp.Header.Get("Content-Type"))
	if contentType == "" {
		return "", fmt.Errorf("unsupported thumbnail content type %q", resp.Header.Get("Content-Type"))
	}

	return contentType, nil
}

func readBroadcastThumbnailBody(body io.Reader) ([]byte, error) {
	data, err := httputil.ReadAllLimited(body, maxBroadcastThumbnailBytes)
	if err != nil {
		return nil, fmt.Errorf("read thumbnail: %w", err)
	}

	if len(data) == 0 {
		return nil, errors.New("thumbnail body is empty")
	}

	return data, nil
}

var broadcastThumbnailFallbackNames = []string{"maxresdefault.jpg", "sddefault.jpg", "hqdefault.jpg", "mqdefault.jpg"}

func broadcastThumbnailCandidates(entry *handlercore.BroadcastHistoryEntry) []string {
	candidates := make([]string, 0, 6)

	if thumbnailURLMatchesVideo(entry.ThumbnailURL, entry.VideoID) {
		if promoted := promoteYouTubeThumbnailURL(entry.ThumbnailURL, "maxresdefault.jpg"); promoted != "" {
			candidates = append(candidates, promoted)
		}

		candidates = append(candidates, strings.TrimSpace(entry.ThumbnailURL))
	}

	for _, name := range broadcastThumbnailFallbackNames {
		candidates = append(candidates, fmt.Sprintf("https://i.ytimg.com/vi/%s/%s", entry.VideoID, name))
	}

	return uniqueStrings(candidates)
}

func promoteYouTubeThumbnailURL(rawURL, filename string) string {
	trimmed := strings.TrimSpace(rawURL)
	if trimmed == "" || !imagehost.ThumbnailHosts.AllowsURL(trimmed) {
		return ""
	}

	parsed, err := url.Parse(trimmed)
	if err != nil {
		return ""
	}

	parsed.Path = path.Join(path.Dir(parsed.Path), filename)
	parsed.RawQuery = ""
	parsed.Fragment = ""

	return parsed.String()
}

func thumbnailURLMatchesVideo(rawURL, videoID string) bool {
	videoID = strings.TrimSpace(videoID)
	if videoID == "" || !validYouTubeVideoID(videoID) {
		return false
	}

	trimmed := strings.TrimSpace(rawURL)
	if trimmed == "" || !imagehost.ThumbnailHosts.AllowsURL(trimmed) {
		return false
	}

	parsed, err := url.Parse(trimmed)
	if err != nil {
		return false
	}

	return thumbnailPathContainsVideoID(parsed.EscapedPath(), videoID)
}

func thumbnailPathContainsVideoID(escapedPath, videoID string) bool {
	if escapedPath == "" {
		return false
	}

	for segment := range strings.SplitSeq(escapedPath, "/") {
		unescaped, err := url.PathUnescape(segment)
		if err != nil {
			unescaped = segment
		}

		if unescaped == videoID {
			return true
		}
	}

	return false
}

func normalizeThumbnailContentType(raw string) string {
	mediaType, _, err := mime.ParseMediaType(raw)
	if err != nil {
		return ""
	}

	switch strings.ToLower(mediaType) {
	case "image/jpeg", "image/png", "image/webp":
		return strings.ToLower(mediaType)
	default:
		return ""
	}
}

func validYouTubeVideoID(videoID string) bool {
	return shortlink.ValidYouTubeVideoID(strings.TrimSpace(videoID))
}

func uniqueStrings(values []string) []string {
	seen := make(map[string]struct{}, len(values))
	result := make([]string, 0, len(values))

	for _, value := range values {
		if value == "" {
			continue
		}

		if _, ok := seen[value]; ok {
			continue
		}

		seen[value] = struct{}{}
		result = append(result, value)
	}

	return result
}
