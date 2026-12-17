package main

import (
	"bytes"
	"encoding/base64"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"maps"
	"math"
	"slices"
	"sort"
	"strings"
	"sync"
)

const (
	spriteW     = 48
	spriteH     = 10
	spriteScale = 4
)

type canvas [spriteH][spriteW]byte

func (c *canvas) put(x, y int, ch byte) {
	if ch == ' ' || x < 0 || y < 0 || x >= spriteW || y >= spriteH {
		return
	}
	c[y][x] = ch
}

func (c *canvas) draw(x, y int, rows ...string) {
	for dy, row := range rows {
		for dx := 0; dx < len(row); dx++ {
			c.put(x+dx, y+dy, row[dx])
		}
	}
}

var spriteInk = map[byte]string{
	'#': "ink", '+': "inkDim", '.': "inkFaint", 'a': "accent",
	'w': "stWork", 'n': "stNeed", 'r': "stReady", 'f': "stFail",
}

type sprite struct {
	name   string
	frames int
	still  int
	paint  func(c *canvas, i int)
}

type SpriteDef struct {
	Frames [][]string `json:"frames"`
	Still  int        `json:"still,omitempty"`
}

const maxSpriteFrames = 80

func customSprite(name string, d SpriteDef) sprite {
	return sprite{name, len(d.Frames), d.Still, func(c *canvas, i int) {
		c.draw(0, 0, d.Frames[i%len(d.Frames)]...)
	}}
}

func builtinSprite(name string) (sprite, bool) {
	for _, s := range sprites {
		if s.name == name {
			return s, true
		}
	}
	return sprite{}, false
}

func spriteNamed(set Settings, name string) (sprite, bool) {
	if s, ok := builtinSprite(name); ok {
		return s, true
	}
	if d, ok := set.Sprites[name]; ok && len(d.Frames) > 0 {
		return customSprite(name, d), true
	}
	return sprites[0], false
}

func keepCustomSprites(set Settings) Settings {
	taken := func(n string) bool {
		_, custom := set.Sprites[n]
		_, builtin := builtinSprite(n)
		return custom || builtin
	}
	for _, name := range slices.Sorted(maps.Keys(set.Sprites)) {
		if _, ok := builtinSprite(name); !ok {
			continue
		}
		mine := "my " + name
		for n := 2; taken(mine); n++ {
			mine = fmt.Sprintf("my %s %d", name, n)
		}
		set.Sprites = maps.Clone(set.Sprites)
		set.Sprites[mine] = set.Sprites[name]
		delete(set.Sprites, name)
		if slices.Contains(set.SpritesOff, name) {
			set.SpritesOff = append(withoutName(set.SpritesOff, name), mine)
		}
	}
	return set
}

func spriteNames(set Settings) []string {
	var names, custom []string
	for _, s := range sprites {
		names = append(names, s.name)
	}
	for n, d := range set.Sprites {
		if _, ok := builtinSprite(n); !ok && len(d.Frames) > 0 {
			custom = append(custom, n)
		}
	}
	sort.Strings(custom)
	return append(names, custom...)
}

func spritesOn(set Settings) []string {
	var on []string
	for _, n := range spriteNames(set) {
		if !slices.Contains(set.SpritesOff, n) {
			on = append(on, n)
		}
	}
	return on
}

func spritePool(set Settings) []string {
	if on := spritesOn(set); len(on) > 0 {
		return on
	}
	var all []string
	for _, s := range sprites {
		all = append(all, s.name)
	}
	return all
}

func spriteText(sp sprite, i int) []string {
	var c canvas
	sp.paint(&c, i)
	rows := make([]string, spriteH)
	last := 0
	for y := range spriteH {
		b := make([]byte, spriteW)
		for x := range spriteW {
			b[x] = ' '
			if c[y][x] != 0 {
				b[x] = c[y][x]
			}
		}
		rows[y] = strings.TrimRight(string(b), " ")
		if rows[y] != "" {
			last = y + 1
		}
	}
	return rows[:last]
}

var sprites = []sprite{
	{"switchboard", 64, 50, paintSwitchboard},
	{"typist", typistFrames, 0, paintTypist},
	{"teacup", 12, 0, paintTeacup},
	{"signal", 48, 12, paintSignal},
	{"robot", 48, 0, paintRobot},
	{"gears", 16, 0, paintGears},
	{"planet", 40, 32, paintPlanet},
	{"rocket", 32, 0, paintRocket},
}

func smooth(t float64) float64 {
	t = min(max(t, 0), 1)
	return t * t * (3 - 2*t)
}

func curve(c *canvas, x0, y0, cx, cy, x1, y1 float64, ch byte) {
	for k := 0; k <= 64; k++ {
		t := float64(k) / 64
		u := 1 - t
		x := u*u*x0 + 2*u*t*cx + t*t*x1
		y := u*u*y0 + 2*u*t*cy + t*t*y1
		c.put(int(math.Round(x)), int(math.Round(y)), ch)
	}
}

var jacks = []int{14, 18, 22, 26, 30, 34}

var patches = []struct {
	from, to int
	ink      byte
}{{0, 3, 'a'}, {4, 1, 'n'}, {2, 5, 'r'}}

func paintSwitchboard(c *canvas, i int) {
	for _, x := range jacks {
		c.draw(x-1, 0, " . ", "", "+++")
	}
	for k, p := range patches {
		t := smooth(float64(i-2-k*14) / 8)
		if i >= 56 {
			t = 1 - smooth(float64(i-56)/6)
		}
		if t == 0 {
			continue
		}
		xa, xb := float64(jacks[p.from]), float64(jacks[p.to])
		xe := xa + (xb-xa)*t
		ye := 3 + 4*math.Sin(math.Pi*t)
		low := min(5+math.Abs(xe-xa)/6, 8.5)
		curve(c, xa, 3, (xa+xe)/2, 2*low-(3+ye)/2, xe, ye, p.ink)
		if t < 1 {
			c.put(int(math.Round(xe)), int(math.Round(ye)), '#')
			continue
		}
		if i < 48 || i >= 56 || i%4 < 2 {
			lamp := strings.Repeat(string(p.ink), 3)
			c.draw(jacks[p.from]-1, 0, lamp)
			c.draw(jacks[p.to]-1, 0, lamp)
		}
	}
}

var typed = []string{
	"aaa ##### #",
	"  ## ####",
	"  ##### ## ##",
	"a",
	"aaa #### ##",
	"  ###",
}

const typedPause = 4

var typistFrames = func() int {
	n := 0
	for _, l := range typed {
		n += len(l) + typedPause
	}
	return n
}()

func paintTypist(c *canvas, i int) {
	line, n := 0, i
	for n >= len(typed[line])+typedPause {
		n -= len(typed[line]) + typedPause
		line++
	}
	cur := typed[line]
	typing := n < len(cur)
	press := typing && cur[n] != ' '
	n = min(n, len(cur))

	c.draw(22, 0,
		"+++++++++++++++++",
		"+               +",
		"+               +",
		"+               +",
		"+               +",
		"+               +",
		"+++++++++++++++++",
		"       +++       ",
	)
	for r := range 3 {
		l := typed[(line-2+r+len(typed))%len(typed)]
		if r == 2 {
			l = cur[:n]
		}
		for x := range len(l) {
			c.put(24+x, 1+2*r, l[x])
		}
	}
	if typing || i%4 < 2 {
		c.put(24+n, 5, 'w')
	}

	eyes := " ++w+w "
	if !typing {
		eyes = " +w+w+ "
	}
	c.draw(9, 1,
		"   +   ",
		" +++++ ",
		eyes,
		" +++++ ",
		"  +++  ",
		" +++++ ",
	)
	left, right := 5, 5
	if press {
		if n%2 == 0 {
			left = 7
		} else {
			right = 7
		}
	}
	c.put(8, left-1, '+')
	c.put(8, left, '+')
	c.put(16, right-1, '+')
	c.put(16, right, '+')
	c.draw(7, 8, "+.+.+.+.+.+")
	for x := 4; x <= 42; x++ {
		c.put(x, 9, '.')
	}
	if press {
		c.put(8+(n*5)%9/2*2, 8, '#')
	}
}

var teacup = []string{
	"+++++++++  ",
	"+nnnnnnn+++",
	"+nnnnnnn+ +",
	" +nnnnn+++ ",
	"  +++++    ",
}

func paintTeacup(c *canvas, i int) {
	c.draw(19, 4, teacup...)
	c.draw(17, 9, "+++++++++++++")
	for k, x := range []int{21, 23, 25} {
		p := (i + k*2) % 4
		w := ((i/2 + k) % 2)
		c.put(x+w, 3-p, '.')
	}
}

func mirror(rows []string) []string {
	out := make([]string, len(rows))
	w := 0
	for _, r := range rows {
		w = max(w, len(r))
	}
	for i, r := range rows {
		b := []byte(r + strings.Repeat(" ", w-len(r)))
		slices.Reverse(b)
		out[i] = string(b)
	}
	return out
}

func arc(c *canvas, cx, cy, r float64, dir float64, ch byte) {
	for y := range spriteH {
		for x := range spriteW {
			dx, dy := float64(x)-cx, float64(y)-cy
			if dx*dir > 0 && math.Abs(dy) <= math.Abs(dx)*0.8 && math.Abs(math.Hypot(dx, dy)-r) < 0.5 {
				c.put(x, y, ch)
			}
		}
	}
}

var dish = []string{
	"  ##   ",
	" #     ",
	"#  ++  ",
	" #     ",
	"  ##   ",
	" +     ",
	" +     ",
	"+++    ",
}

var dishBack = mirror(dish)

func paintSignal(c *canvas, i int) {
	c.draw(10, 2, dish...)
	c.draw(31, 2, dishBack...)
	sent, back := byte('.'), byte('.')
	for k := range 3 {
		if r := float64(i-k*3) * 2; r > 1 && r < 17 {
			arc(c, 15, 4, r, 1, 'a')
		}
		if r := float64(i-24-k*3) * 2; r > 1 && r < 17 {
			arc(c, 32, 4, r, -1, 'r')
		}
	}
	switch {
	case i < 8:
		sent = 'a'
	case i < 22:
		back = 'a'
	case i < 32:
		back = 'r'
	case i < 46:
		sent = 'r'
	}
	c.put(15, 4, sent)
	c.put(32, 4, back)
}

func paintRobot(c *canvas, i int) {
	x, walking := 10, false
	switch {
	case i < 16:
		x, walking = 10+i, true
	case i < 24:
		x = 25
	case i < 40:
		x, walking = 25-(i-24), true
	}
	eyes := " +w+w+ "
	if !walking {
		eyes = " +.+.+ "
		k := i % 8
		c.put(x+7+k/3, 3-k/3, '.')
	}
	legs := " ++ ++ "
	if walking && i%2 == 1 {
		legs = "  +++  "
	}
	c.draw(x, 1,
		"   +   ",
		" +++++ ",
		eyes,
		" +++++ ",
		"  +++  ",
		"+++++++",
		"  +++  ",
		"  + +  ",
		legs,
	)
}

func paintGears(c *canvas, i int) {
	th := float64(i) * math.Pi / 24
	gear(c, 19, 5, th, 'a')
	gear(c, 28, 5, -th+math.Pi/6, '+')
}

func gear(c *canvas, cx, cy int, th float64, ch byte) {
	solid := func(dx, dy float64) bool {
		d := math.Hypot(dx, dy)
		if d < 1.6 || d > 4.7 {
			return false
		}
		if d <= 2.9 {
			return true
		}
		for k := range 6 {
			a := th + float64(k)*math.Pi/3
			if math.Abs(-dx*math.Sin(a)+dy*math.Cos(a)) <= 1 && dx*math.Cos(a)+dy*math.Sin(a) > 0 {
				return true
			}
		}
		return false
	}
	for y := cy - 5; y <= cy+5; y++ {
		for x := cx - 5; x <= cx+5; x++ {
			n := 0
			for sy := range 4 {
				for sx := range 4 {
					if solid(float64(x-cx)+(float64(sx)-1.5)/4, float64(y-cy)+(float64(sy)-1.5)/4) {
						n++
					}
				}
			}
			if n >= 8 {
				c.put(x, y, ch)
			}
		}
	}
}

func paintPlanet(c *canvas, i int) {
	const cx, cy = 24, 5
	built := 10
	if i < 30 {
		built = i / 3
		for y := range spriteH {
			c.put(17, y, '.')
			c.put(31, y, '.')
		}
		for x := 18; x < 31; x += 2 {
			c.put(x, 1, '.')
			c.put(x, 9, '.')
		}
	}
	for y := spriteH - built; y < spriteH; y++ {
		for x := cx - 5; x <= cx+5; x++ {
			if math.Hypot(float64(x-cx), float64(y-cy)) > 4.4 {
				continue
			}
			ch := byte('a')
			if (x*7+y*3)%5 < 2 {
				ch = 'r'
			}
			c.put(x, y, ch)
		}
	}
	if i < 30 {
		c.put(20+i%9, spriteH-built-1, '#')
	} else if i%4 < 2 {
		c.put(34, 1, '#')
	}
}

var rocket = []string{
	"++          ",
	"+++######   ",
	" ##a##a####+",
	"+++######   ",
	"++          ",
}

func paintRocket(c *canvas, i int) {
	for k := range 12 {
		speed := 1 + k%3
		x := 8 + ((k*13-i*speed)%32+32)%32
		ch := byte('.')
		if speed == 3 {
			ch = '+'
		}
		c.put(x, (k*7+1)%spriteH, ch)
	}
	x, y := 22, 2
	if i%16 >= 8 {
		y = 3
	}
	for r := range 5 {
		for dx := -6; dx < len(rocket[0]); dx++ {
			c[y+r][x+dx] = 0
		}
	}
	c.draw(x, y, rocket...)
	long := 3 + (i/2)%3
	for dx := 1; dx <= long; dx++ {
		c.put(x-dx, y+2, "nnf"[min(dx-1, 2)])
	}
	c.put(x-1, y+1, "nf"[i%2])
	c.put(x-1, y+3, "fn"[i%2])
	c.put(x-long-1-(i%2), y+2, '.')
}

type spriteKey struct {
	c   canvas
	pal string
}

var spriteCache = struct {
	sync.Mutex
	m map[spriteKey]string
}{m: map[spriteKey]string{}}

func spritePalette(set Settings) (string, map[byte]color.NRGBA) {
	cols := map[byte]color.NRGBA{}
	var sig strings.Builder
	for ch, tok := range spriteInk {
		r, g, b := tokenRGB(set, tok)
		col := color.NRGBA{uint8(r*255 + 0.5), uint8(g*255 + 0.5), uint8(b*255 + 0.5), 255}
		cols[ch] = col
	}
	for _, ch := range []byte("#+.awnrf") {
		col := cols[ch]
		sig.Write([]byte{col.R, col.G, col.B})
	}
	return sig.String(), cols
}

func spriteFrame(set Settings, name string, i int) string {
	sig, cols := spritePalette(set)
	sp, _ := spriteNamed(set, name)
	var c canvas
	sp.paint(&c, i)
	key := spriteKey{c, sig}
	spriteCache.Lock()
	defer spriteCache.Unlock()
	if u, ok := spriteCache.m[key]; ok {
		return u
	}
	img := image.NewNRGBA(image.Rect(0, 0, spriteW*spriteScale, spriteH*spriteScale))
	for y := range spriteH {
		for x := range spriteW {
			if c[y][x] == 0 {
				continue
			}
			col := cols[c[y][x]]
			for dy := range spriteScale {
				for dx := range spriteScale {
					img.SetNRGBA(x*spriteScale+dx, y*spriteScale+dy, col)
				}
			}
		}
	}
	var buf bytes.Buffer
	png.Encode(&buf, img)
	u := "data:image/png;base64," + base64.StdEncoding.EncodeToString(buf.Bytes())
	spriteCache.m[key] = u
	return u
}
