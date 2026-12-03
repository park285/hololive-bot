package render

import (
	"bytes"
	"fmt"
	"image"
	"image/jpeg"

	xdraw "golang.org/x/image/draw"

	"github.com/kapu/hololive-shared/pkg/service/messagestrings"
)

const (
	calendarOutputWidth    = 1080
	calendarOutputHeight   = 1440
	calendarJPEGQuality    = 85
	calendarJPEGBufferHint = 128 << 10
)

type calendarMetrics struct {
	strings *messagestrings.Store
}

func newCalendarMetrics(_ float64) calendarMetrics {
	return calendarMetrics{}
}

func (c *calCanvas) EncodeJPEG(outW, outH int) ([]byte, error) {
	dst := image.NewRGBA(image.Rect(0, 0, outW, outH))
	xdraw.CatmullRom.Scale(dst, dst.Bounds(), c.img, c.img.Bounds(), xdraw.Src, nil)

	var buf bytes.Buffer

	buf.Grow(calendarJPEGBufferHint)

	if err := jpeg.Encode(&buf, dst, &jpeg.Options{Quality: calendarJPEGQuality}); err != nil {
		return nil, fmt.Errorf("encode calendar jpeg: %w", err)
	}

	return buf.Bytes(), nil
}
