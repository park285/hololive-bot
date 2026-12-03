package render

import (
	"hash/fnv"
	"sync"
)

const (
	maxTrackedWrittenVersions = 4096
	commitStripeCount         = 64
)

type writtenCacheVersion struct {
	generation     uint64
	contentVersion int64
}

type renderGeneration[S comparable] struct {
	mu      sync.Mutex
	seq     uint64
	global  uint64
	scopes  map[S]uint64
	written map[string]writtenCacheVersion
	stripes [commitStripeCount]sync.Mutex
}

func newRenderGeneration[S comparable]() *renderGeneration[S] {
	return &renderGeneration[S]{
		scopes:  make(map[S]uint64),
		written: make(map[string]writtenCacheVersion),
	}
}

func (g *renderGeneration[S]) current(scope S) uint64 {
	if g == nil {
		return 0
	}

	g.mu.Lock()
	defer g.mu.Unlock()

	return max(g.global, g.scopes[scope])
}

func (g *renderGeneration[S]) advanceScope(scope S) uint64 {
	if g == nil {
		return 0
	}

	g.mu.Lock()
	defer g.mu.Unlock()

	g.seq++

	g.scopes[scope] = g.seq

	return g.seq
}

func (g *renderGeneration[S]) advanceAll() uint64 {
	if g == nil {
		return 0
	}

	g.mu.Lock()
	defer g.mu.Unlock()

	g.seq++

	g.global = g.seq
	clear(g.scopes)

	return g.seq
}

func (g *renderGeneration[S]) isStale(scope S, gen uint64) bool {
	if g == nil {
		return false
	}

	g.mu.Lock()
	defer g.mu.Unlock()

	return gen < max(g.global, g.scopes[scope])
}

func (g *renderGeneration[S]) commitShared(scope S, sharedKey string, gen uint64, contentVersion int64, writeFn func()) bool {
	if g == nil {
		if writeFn != nil {
			writeFn()
		}

		return true
	}

	stripe := &g.stripes[sharedKeyStripe(sharedKey)]
	stripe.Lock()
	defer stripe.Unlock()

	if !g.reserveSharedWrite(scope, sharedKey, gen, contentVersion) {
		return false
	}

	if writeFn != nil {
		writeFn()
	}

	return true
}

func (g *renderGeneration[S]) reserveSharedWrite(scope S, sharedKey string, gen uint64, contentVersion int64) bool {
	g.mu.Lock()
	defer g.mu.Unlock()

	if gen < max(g.global, g.scopes[scope]) {
		return false
	}

	if prev, ok := g.written[sharedKey]; ok {
		if gen < prev.generation {
			return false
		}

		if gen == prev.generation && contentVersion < prev.contentVersion {
			return false
		}
	}

	if len(g.written) >= maxTrackedWrittenVersions {
		clear(g.written)
	}

	g.written[sharedKey] = writtenCacheVersion{
		generation:     gen,
		contentVersion: contentVersion,
	}

	return true
}

func sharedKeyStripe(key string) uint64 {
	h := fnv.New64a()

	_, _ = h.Write([]byte(key))

	return h.Sum64() % commitStripeCount
}
