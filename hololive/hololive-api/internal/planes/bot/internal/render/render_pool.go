package render

import (
	"bytes"
	"image"
	"sync"

	xdraw "golang.org/x/image/draw"
	"golang.org/x/image/vector"
)

const (
	calScratchMaxCanvasBytes    = 26 << 20
	calScratchMaxDownscaleBytes = 8 << 20
	calScratchMaxLeafBytes      = 26 << 20
	calScratchMaxBlurBytes      = 16 << 10
	calScratchMaxJPEGBytes      = 1 << 20
)

type calRenderScratch struct {
	canvasPix    []byte
	downscalePix []byte
	rasterizer   *vector.Rasterizer
	leafMaskPix  []byte
	leafRGBAPix  []byte
	blurTmp      []uint8
	jpegBuf      bytes.Buffer
}

var calScratchPool = sync.Pool{
	New: func() any {
		return &calRenderScratch{
			rasterizer: &vector.Rasterizer{},
		}
	},
}

var calScalerCache sync.Map

func acquireCalScratch() *calRenderScratch {
	s, ok := calScratchPool.Get().(*calRenderScratch)
	if !ok || s == nil {
		return &calRenderScratch{rasterizer: &vector.Rasterizer{}}
	}

	if s.rasterizer == nil {
		s.rasterizer = &vector.Rasterizer{}
	}

	return s
}

func releaseCalScratch(s *calRenderScratch) {
	if s == nil {
		return
	}

	if cap(s.canvasPix) > calScratchMaxCanvasBytes {
		s.canvasPix = nil
	}

	if cap(s.downscalePix) > calScratchMaxDownscaleBytes {
		s.downscalePix = nil
	}

	if cap(s.leafMaskPix) > calScratchMaxLeafBytes {
		s.leafMaskPix = nil
	}

	if cap(s.leafRGBAPix) > calScratchMaxLeafBytes {
		s.leafRGBAPix = nil
	}

	if cap(s.blurTmp) > calScratchMaxBlurBytes {
		s.blurTmp = nil
	}

	if s.jpegBuf.Cap() > calScratchMaxJPEGBytes {
		s.jpegBuf = bytes.Buffer{}
	} else {
		s.jpegBuf.Reset()
	}

	calScratchPool.Put(s)
}

func reuseByteBuf(buf []byte, need int) []byte {
	if cap(buf) < need {
		return make([]byte, need)
	}

	return buf[:need]
}

func (s *calRenderScratch) canvasImage(w, h int) *image.RGBA {
	rect := image.Rect(0, 0, w, h)
	need := w * h * 4

	if s == nil || need > calScratchMaxCanvasBytes {
		return image.NewRGBA(rect)
	}

	s.canvasPix = reuseByteBuf(s.canvasPix, need)
	clear(s.canvasPix)

	return &image.RGBA{Pix: s.canvasPix, Stride: w * 4, Rect: rect}
}

func (s *calRenderScratch) downscaleImage(w, h int) *image.RGBA {
	rect := image.Rect(0, 0, w, h)
	need := w * h * 4

	if s == nil || need > calScratchMaxDownscaleBytes {
		return image.NewRGBA(rect)
	}

	s.downscalePix = reuseByteBuf(s.downscalePix, need)

	return &image.RGBA{Pix: s.downscalePix, Stride: w * 4, Rect: rect}
}

func (s *calRenderScratch) leafAlpha(r image.Rectangle, zero bool) *image.Alpha {
	w, h := r.Dx(), r.Dy()
	need := w * h

	if s == nil || need > calScratchMaxLeafBytes {
		return image.NewAlpha(r)
	}

	s.leafMaskPix = reuseByteBuf(s.leafMaskPix, need)

	if zero {
		clear(s.leafMaskPix)
	}

	return &image.Alpha{Pix: s.leafMaskPix, Stride: w, Rect: r}
}

func (s *calRenderScratch) leafRGBA(r image.Rectangle, zero bool) *image.RGBA {
	w, h := r.Dx(), r.Dy()
	need := w * h * 4

	if s == nil || need > calScratchMaxLeafBytes {
		return image.NewRGBA(r)
	}

	s.leafRGBAPix = reuseByteBuf(s.leafRGBAPix, need)

	if zero {
		clear(s.leafRGBAPix)
	}

	return &image.RGBA{Pix: s.leafRGBAPix, Stride: w * 4, Rect: r}
}

func (s *calRenderScratch) blurScratch(n int) []uint8 {
	if s == nil || n > calScratchMaxBlurBytes {
		return make([]uint8, n)
	}

	s.blurTmp = reuseByteBuf(s.blurTmp, n)

	return s.blurTmp
}

func calDownscaleScaler(outW, outH, srcW, srcH int) xdraw.Scaler {
	if outW <= 0 || outH <= 0 || srcW <= 0 || srcH <= 0 {
		return xdraw.CatmullRom.NewScaler(outW, outH, srcW, srcH)
	}

	if outW > 2048 || outH > 2048 || srcW > 4096 || srcH > 4096 {
		return xdraw.CatmullRom.NewScaler(outW, outH, srcW, srcH)
	}

	key := [4]int{outW, outH, srcW, srcH}
	if cached, ok := calScalerCache.Load(key); ok {
		if scaler, valid := cached.(xdraw.Scaler); valid {
			return scaler
		}
	}

	scaler := xdraw.CatmullRom.NewScaler(outW, outH, srcW, srcH)
	actual, _ := calScalerCache.LoadOrStore(key, scaler)

	if stored, valid := actual.(xdraw.Scaler); valid {
		return stored
	}

	return scaler
}
