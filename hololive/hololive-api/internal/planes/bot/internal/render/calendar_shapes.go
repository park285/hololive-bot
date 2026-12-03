package render

import "math"

func calRect(x, y, w, h float64) calShape {
	return calShape{subs: []calSubpath{{closed: true, pts: []calPt{{X: x, Y: y}, {X: x + w, Y: y}, {X: x + w, Y: y + h}, {X: x, Y: y + h}}}}}
}

func calPoly(pts ...calPt) calShape {
	return calShape{subs: []calSubpath{{closed: true, pts: pts}}}
}

func calRRect(x, y, w, h, r float64) calShape {
	r = min(r, w/2, h/2)
	if r <= 0 {
		return calRect(x, y, w, h)
	}

	var s calShape

	s.MoveTo(x+r, y)
	s.LineTo(x+w-r, y)
	s.Arc(x+w-r, y+r, r, r, -math.Pi/2, 0)
	s.LineTo(x+w, y+h-r)
	s.Arc(x+w-r, y+h-r, r, r, 0, math.Pi/2)
	s.LineTo(x+r, y+h)
	s.Arc(x+r, y+h-r, r, r, math.Pi/2, math.Pi)
	s.LineTo(x, y+r)
	s.Arc(x+r, y+r, r, r, math.Pi, 3*math.Pi/2)
	s.Close()

	return s
}

func calCircle(cx, cy, r float64) calShape {
	n := calCurveSteps(2 * math.Pi * r)
	pts := make([]calPt, n)

	for i := range n {
		a := 2 * math.Pi * float64(i) / float64(n)

		pts[i] = calPt{X: cx + r*math.Cos(a), Y: cy + r*math.Sin(a)}
	}

	return calShape{subs: []calSubpath{{closed: true, pts: pts}}}
}

func calSparkle(cx, cy, r float64) calShape {
	k := r * 0.19

	var s calShape

	s.MoveTo(cx, cy-r)
	s.QuadTo(cx+k, cy-k, cx+r, cy)
	s.QuadTo(cx+k, cy+k, cx, cy+r)
	s.QuadTo(cx-k, cy+k, cx-r, cy)
	s.QuadTo(cx-k, cy-k, cx, cy-r)
	s.Close()

	return s
}

func calRoundedTri(cx, cy, r, cr, angle float64) calShape {
	var verts [3]calPt

	for i := range 3 {
		a := angle + float64(i)*2*math.Pi/3

		verts[i] = calPt{X: cx + r*math.Cos(a), Y: cy + r*math.Sin(a)}
	}

	var s calShape

	for i := range 3 {
		prev := verts[(i+2)%3]
		cur := verts[i]
		nxt := verts[(i+1)%3]
		dx1, dy1 := prev.X-cur.X, prev.Y-cur.Y
		l1 := math.Hypot(dx1, dy1)
		dx2, dy2 := nxt.X-cur.X, nxt.Y-cur.Y
		l2 := math.Hypot(dx2, dy2)
		d := min(cr, l1*0.35, l2*0.35)
		p1 := calPt{X: cur.X + dx1/l1*d, Y: cur.Y + dy1/l1*d}
		p2 := calPt{X: cur.X + dx2/l2*d, Y: cur.Y + dy2/l2*d}

		if i == 0 {
			s.MoveTo(p1.X, p1.Y)
		} else {
			s.LineTo(p1.X, p1.Y)
		}

		s.QuadTo(cur.X, cur.Y, p2.X, p2.Y)
	}

	s.Close()

	return s
}
