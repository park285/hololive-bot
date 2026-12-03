package schedulecard

import (
	"image"
	"sync"

	xdraw "golang.org/x/image/draw"
	"golang.org/x/image/vector"
)

const (
	schedScratchMaxCanvasBytes    = 26 << 20
	schedScratchMaxDownscaleBytes = 8 << 20
	schedScratchMaxLeafBytes      = 26 << 20
	schedScratchMaxBlurBytes      = 16 << 10
	schedScratchMaxJPEGBytes      = 1 << 20
)

type schedRenderScratch struct {
	canvasPix    []byte
	downscalePix []byte
	rasterizer   *vector.Rasterizer
	leafMaskPix  []byte
	leafRGBAPix  []byte
	blurTmp      []uint8
	jpegBuf      []byte
}

var schedScratchPool = sync.Pool{
	New: func() any {
		return &schedRenderScratch{
			rasterizer: &vector.Rasterizer{},
		}
	},
}

var schedScalerCache sync.Map

func acquireSchedScratch() *schedRenderScratch {
	s, ok := schedScratchPool.Get().(*schedRenderScratch)
	if !ok || s == nil {
		return &schedRenderScratch{rasterizer: &vector.Rasterizer{}}
	}

	if s.rasterizer == nil {
		s.rasterizer = &vector.Rasterizer{}
	}

	return s
}

func releaseSchedScratch(s *schedRenderScratch) {
	if s == nil {
		return
	}

	if cap(s.canvasPix) > schedScratchMaxCanvasBytes {
		s.canvasPix = nil
	}

	if cap(s.downscalePix) > schedScratchMaxDownscaleBytes {
		s.downscalePix = nil
	}

	if cap(s.leafMaskPix) > schedScratchMaxLeafBytes {
		s.leafMaskPix = nil
	}

	if cap(s.leafRGBAPix) > schedScratchMaxLeafBytes {
		s.leafRGBAPix = nil
	}

	if cap(s.blurTmp) > schedScratchMaxBlurBytes {
		s.blurTmp = nil
	}

	if cap(s.jpegBuf) > schedScratchMaxJPEGBytes {
		s.jpegBuf = nil
	} else {
		s.jpegBuf = s.jpegBuf[:0]
	}

	schedScratchPool.Put(s)
}

func reuseSchedBytes(buf []byte, need int) []byte {
	if cap(buf) < need {
		return make([]byte, need)
	}

	return buf[:need]
}

func (s *schedRenderScratch) canvasImage(w, h int) *image.RGBA {
	rect := image.Rect(0, 0, w, h)
	need := w * h * 4

	if s == nil || need > schedScratchMaxCanvasBytes {
		return image.NewRGBA(rect)
	}

	s.canvasPix = reuseSchedBytes(s.canvasPix, need)
	clear(s.canvasPix)

	return &image.RGBA{Pix: s.canvasPix, Stride: w * 4, Rect: rect}
}

func (s *schedRenderScratch) downscaleImage(w, h int) *image.RGBA {
	rect := image.Rect(0, 0, w, h)
	need := w * h * 4

	if s == nil || need > schedScratchMaxDownscaleBytes {
		return image.NewRGBA(rect)
	}

	s.downscalePix = reuseSchedBytes(s.downscalePix, need)

	return &image.RGBA{Pix: s.downscalePix, Stride: w * 4, Rect: rect}
}

func (s *schedRenderScratch) leafAlpha(r image.Rectangle, zero bool) *image.Alpha {
	w, h := r.Dx(), r.Dy()
	need := w * h

	if s == nil || need > schedScratchMaxLeafBytes {
		return image.NewAlpha(r)
	}

	s.leafMaskPix = reuseSchedBytes(s.leafMaskPix, need)

	if zero {
		clear(s.leafMaskPix)
	}

	return &image.Alpha{Pix: s.leafMaskPix, Stride: w, Rect: r}
}

func (s *schedRenderScratch) leafRGBA(r image.Rectangle, zero bool) *image.RGBA {
	w, h := r.Dx(), r.Dy()
	need := w * h * 4

	if s == nil || need > schedScratchMaxLeafBytes {
		return image.NewRGBA(r)
	}

	s.leafRGBAPix = reuseSchedBytes(s.leafRGBAPix, need)

	if zero {
		clear(s.leafRGBAPix)
	}

	return &image.RGBA{Pix: s.leafRGBAPix, Stride: w * 4, Rect: r}
}

func (s *schedRenderScratch) blurScratch(n int) []uint8 {
	if s == nil || n > schedScratchMaxBlurBytes {
		return make([]uint8, n)
	}

	s.blurTmp = reuseSchedBytes(s.blurTmp, n)

	return s.blurTmp
}

func (s *schedRenderScratch) jpegScratch(hint int) []byte {
	if s == nil || hint > schedScratchMaxJPEGBytes {
		return make([]byte, 0, max(0, hint))
	}

	if cap(s.jpegBuf) < hint {
		s.jpegBuf = make([]byte, 0, hint)
	}

	return s.jpegBuf[:0]
}

func schedDownscaleScaler(outW, outH, srcW, srcH int) xdraw.Scaler {
	if outW <= 0 || outH <= 0 || srcW <= 0 || srcH <= 0 {
		return xdraw.CatmullRom.NewScaler(outW, outH, srcW, srcH)
	}

	if outW > 2048 || outH > 2048 || srcW > 4096 || srcH > 4096 {
		return xdraw.CatmullRom.NewScaler(outW, outH, srcW, srcH)
	}

	key := [4]int{outW, outH, srcW, srcH}
	if cached, ok := schedScalerCache.Load(key); ok {
		if scaler, valid := cached.(xdraw.Scaler); valid {
			return scaler
		}
	}

	scaler := xdraw.CatmullRom.NewScaler(outW, outH, srcW, srcH)
	actual, _ := schedScalerCache.LoadOrStore(key, scaler)

	if stored, valid := actual.(xdraw.Scaler); valid {
		return stored
	}

	return scaler
}
