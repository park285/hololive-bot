package render

import (
	"bytes"
	"context"
	"log/slog"
	"time"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/sharedcache"
	"github.com/kapu/hololive-shared/pkg/privacylog"
)

const sharedPNGCacheMaxBytes = 8 << 20

var (
	pngSignature  = []byte{0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'}
	jpegSignature = []byte{0xff, 0xd8, 0xff}
)

type sharedRenderCache struct {
	store sharedcache.Store
	ttl   time.Duration
	event string
}

func (c sharedRenderCache) read(ctx context.Context, key string) ([]byte, bool) {
	if c.store == nil {
		return nil, false
	}

	data, ok, err := c.store.Get(ctx, key)
	if err != nil {
		c.logFailure(ctx, "read", key, err)

		return nil, false
	}

	return data, ok
}

func (c sharedRenderCache) write(ctx context.Context, key string, data []byte) {
	if c.store == nil {
		return
	}

	if err := c.store.Set(ctx, key, data, c.ttl); err != nil {
		c.logFailure(ctx, "write", key, err)
	}
}

func (c sharedRenderCache) logFailure(ctx context.Context, operation, key string, err error) {
	if ctx.Err() != nil {
		return
	}

	slog.Default().Warn(c.event,
		slog.String("operation", operation),
		privacylog.CacheKeyAttr(key),
		slog.Any("error", err),
	)
}

func isPNGData(data []byte) bool {
	return bytes.HasPrefix(data, pngSignature)
}

func isJPEGData(data []byte) bool {
	return bytes.HasPrefix(data, jpegSignature)
}

func isCardImageData(data []byte) bool {
	return isJPEGData(data) || isPNGData(data)
}
