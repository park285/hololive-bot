package render

import (
	"time"

	"github.com/prometheus/client_golang/prometheus"
	"github.com/prometheus/client_golang/prometheus/promauto"
)

const (
	renderLabelCache = "cache"

	renderCacheCalendar = "calendar"
	renderCacheSchedule = "schedule"

	renderCacheTierMemory = "memory"
	renderCacheTierShared = "shared"

	renderCacheResultHit  = "hit"
	renderCacheResultMiss = "miss"

	renderEvictionCount = "count"
	renderEvictionBytes = "bytes"

	renderPathRequest = "request"
	renderPathPrewarm = "prewarm"

	renderOutcomeHit       = "hit"
	renderOutcomeRendered  = "rendered"
	renderOutcomeCoalesced = "coalesced"
	renderOutcomeError     = "error"
)

var (
	botRenderCacheRequestsTotal = promauto.NewCounterVec(prometheus.CounterOpts{
		Name: "bot_render_cache_requests_total",
		Help: "Total bot card render cache lookups by cache, tier, path, and result.",
	}, []string{renderLabelCache, "tier", "path", "result"})

	botRenderCacheEntries = promauto.NewGaugeVec(prometheus.GaugeOpts{
		Name: "bot_render_cache_entries",
		Help: "Current number of entries stored in bot in-memory render image LRU cache.",
	}, []string{renderLabelCache})

	botRenderCacheBytes = promauto.NewGaugeVec(prometheus.GaugeOpts{
		Name: "bot_render_cache_bytes",
		Help: "Current total image payload bytes stored in bot in-memory render image LRU cache.",
	}, []string{renderLabelCache})

	botRenderCacheEvictionsTotal = promauto.NewCounterVec(prometheus.CounterOpts{
		Name: "bot_render_cache_evictions_total",
		Help: "Total bot in-memory render cache evictions by cache and reason.",
	}, []string{renderLabelCache, "reason"})

	botRenderCacheStaleSkipsTotal = promauto.NewCounterVec(prometheus.CounterOpts{
		Name: "bot_render_cache_stale_skips_total",
		Help: "Total stale render writes skipped due to generation mismatch.",
	}, []string{renderLabelCache})

	botRenderDurationSeconds = promauto.NewHistogramVec(prometheus.HistogramOpts{
		Name:    "bot_render_duration_seconds",
		Help:    "Bot card render operation duration in seconds.",
		Buckets: []float64{0.00005, 0.0001, 0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0},
	}, []string{"kind", "path", "outcome"})
)

func recordRenderCacheLookup(cache, tier, path, result string) {
	if cache == "" {
		return
	}

	if path == "" {
		path = renderPathRequest
	}

	botRenderCacheRequestsTotal.WithLabelValues(cache, tier, path, result).Inc()
}

func recordRenderCacheState(cache string, entries, bytes int) {
	if cache == "" {
		return
	}

	botRenderCacheEntries.WithLabelValues(cache).Set(float64(entries))
	botRenderCacheBytes.WithLabelValues(cache).Set(float64(bytes))
}

func recordRenderCacheEviction(cache, reason string) {
	if cache == "" {
		return
	}

	botRenderCacheEvictionsTotal.WithLabelValues(cache, reason).Inc()
}

func recordRenderStaleSkip(cache string) {
	if cache == "" {
		return
	}

	botRenderCacheStaleSkipsTotal.WithLabelValues(cache).Inc()
}

func recordRenderDuration(kind, path, outcome string, d time.Duration) {
	if kind == "" {
		return
	}

	botRenderDurationSeconds.WithLabelValues(kind, path, outcome).Observe(d.Seconds())
}
