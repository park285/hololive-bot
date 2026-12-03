package render

import (
	"bytes"
	"fmt"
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
	dst := c.scratch.downscaleImage(outW, outH)
	srcBounds := c.img.Bounds()
	scaler := calDownscaleScaler(outW, outH, srcBounds.Dx(), srcBounds.Dy())
	scaler.Scale(dst, dst.Bounds(), c.img, srcBounds, xdraw.Src, nil)

	var buf *bytes.Buffer

	if c.scratch != nil {
		buf = &c.scratch.jpegBuf
		buf.Reset()
	} else {
		buf = &bytes.Buffer{}
	}

	if buf.Cap() < calendarJPEGBufferHint {
		buf.Grow(calendarJPEGBufferHint)
	}

	if err := jpeg.Encode(buf, dst, &jpeg.Options{Quality: calendarJPEGQuality}); err != nil {
		return nil, fmt.Errorf("encode calendar jpeg: %w", err)
	}

	return bytes.Clone(buf.Bytes()), nil
}
