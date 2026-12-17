package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"image"
	"image/draw"
	"image/gif"
	"image/png"
	"log"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	caution "github.com/nullentropy/caution"

	"switchboard/widget"
)

const (
	imageRoute = "/widget-image/"
	gifPixels  = 16 << 20
	gifsKept   = 12
)

type animation struct {
	frames [][]byte
	delays []time.Duration
}

type imageAsset struct {
	im   *widget.Image
	once sync.Once
	anim *animation
	err  error
}

var imageAssets = struct {
	sync.Mutex
	byKey  map[string]*imageAsset
	frames []string
}{byKey: map[string]*imageAsset{}}

func init() { http.HandleFunc(imageRoute, serveWidgetImage) }

func imageKey(im *widget.Image) string {
	sum := sha256.Sum256(im.Data)
	return hex.EncodeToString(sum[:16])
}

func imageSrc(im *widget.Image, frame int) string {
	key := imageKey(im)
	imageAssets.Lock()
	if _, ok := imageAssets.byKey[key]; !ok {
		imageAssets.byKey[key] = &imageAsset{im: im}
	}
	imageAssets.Unlock()
	if frame < 0 {
		return imageRoute + key
	}
	return imageRoute + key + "?frame=" + strconv.Itoa(frame)
}

func assetFor(im *widget.Image) *imageAsset {
	key := imageKey(im)
	imageSrc(im, -1)
	imageAssets.Lock()
	defer imageAssets.Unlock()
	return imageAssets.byKey[key]
}

func (a *imageAsset) decode() (*animation, error) {
	a.once.Do(func() {
		if a.im.Type == "image/gif" {
			a.anim, a.err = decodeGIF(a.im.Data)
			return
		}
		img, _, err := image.Decode(bytes.NewReader(a.im.Data))
		if err != nil {
			a.err = err
			return
		}
		var b bytes.Buffer
		if a.err = png.Encode(&b, img); a.err == nil {
			a.anim = &animation{frames: [][]byte{b.Bytes()}, delays: []time.Duration{0}}
		}
	})
	return a.anim, a.err
}

func (a *imageAsset) keepDecoded(key string) {
	imageAssets.Lock()
	defer imageAssets.Unlock()
	for i, k := range imageAssets.frames {
		if k == key {
			imageAssets.frames = append(imageAssets.frames[:i:i], imageAssets.frames[i+1:]...)
			break
		}
	}
	imageAssets.frames = append(imageAssets.frames, key)
	if len(imageAssets.frames) > gifsKept {
		if old := imageAssets.byKey[imageAssets.frames[0]]; old != nil {
			imageAssets.byKey[imageAssets.frames[0]] = &imageAsset{im: old.im}
		}
		imageAssets.frames = imageAssets.frames[1:]
	}
}

func imageFrames(im *widget.Image) (*animation, error) {
	a := assetFor(im)
	anim, err := a.decode()
	if err == nil {
		a.keepDecoded(imageKey(im))
	}
	return anim, err
}

func serveWidgetImage(w http.ResponseWriter, r *http.Request) {
	key := strings.TrimPrefix(r.URL.Path, imageRoute)
	imageAssets.Lock()
	a := imageAssets.byKey[key]
	imageAssets.Unlock()
	if a == nil {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Cache-Control", "max-age=31536000, immutable")
	frame := r.URL.Query().Get("frame")
	if frame == "" && a.im.Type != "image/webp" {
		w.Header().Set("Content-Type", a.im.Type)
		_, _ = w.Write(a.im.Data)
		return
	}
	n, _ := strconv.Atoi(frame)
	anim, err := imageFrames(a.im)
	if err != nil || n < 0 || n >= len(anim.frames) {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", "image/png")
	_, _ = w.Write(anim.frames[n])
}

func decodeGIF(data []byte) (*animation, error) {
	g, err := gif.DecodeAll(bytes.NewReader(data))
	if err != nil {
		return nil, err
	}
	bounds := image.Rect(0, 0, g.Config.Width, g.Config.Height)
	if bounds.Empty() && len(g.Image) > 0 {
		bounds = g.Image[0].Bounds()
	}
	step := 1
	if px := bounds.Dx() * bounds.Dy(); px > 0 {
		step = max(1, (len(g.Image)*px+gifPixels-1)/gifPixels)
	}
	canvas := image.NewRGBA(bounds)
	a := &animation{}
	for i, frame := range g.Image {
		disposal := byte(gif.DisposalNone)
		if i < len(g.Disposal) {
			disposal = g.Disposal[i]
		}
		var before *image.RGBA
		if disposal == gif.DisposalPrevious {
			before = image.NewRGBA(bounds)
			copy(before.Pix, canvas.Pix)
		}
		draw.Draw(canvas, frame.Bounds(), frame, frame.Bounds().Min, draw.Over)
		delay := 100 * time.Millisecond
		if i < len(g.Delay) && g.Delay[i] > 1 {
			delay = time.Duration(g.Delay[i]) * 10 * time.Millisecond
		}
		if i%step == 0 {
			var out bytes.Buffer
			if err := png.Encode(&out, canvas); err != nil {
				return nil, err
			}
			a.frames = append(a.frames, out.Bytes())
			a.delays = append(a.delays, delay)
		} else {
			a.delays[len(a.delays)-1] += delay
		}
		switch disposal {
		case gif.DisposalBackground:
			draw.Draw(canvas, frame.Bounds(), image.Transparent, image.Point{}, draw.Src)
		case gif.DisposalPrevious:
			canvas = before
		}
	}
	return a, nil
}

func imageFit(pw, ph, avail, maxH float64) (w, h float64) {
	w = min(pw, avail)
	h = w * ph / pw
	if h > maxH {
		h = maxH
		w = h * pw / ph
	}
	return w, h
}

func imageStoreDir(h *Hub, id string) string {
	if h == nil || h.path == "" || id == "" {
		return ""
	}
	return filepath.Join(filepath.Dir(h.path), "widget-images", id)
}

func (a *Agent) imageBytes(except string) int {
	n := 0
	for id, i := range a.widgets {
		if id == except || i >= len(a.Entries) {
			continue
		}
		if e := a.Entries[i]; e.Kind == EntryWidget && e.Widget.Image != nil {
			n += len(e.Widget.Image.Data)
		}
	}
	return n
}

func (a *Agent) checkImageRoom(w *widget.Widget) error {
	if w.Image == nil {
		return nil
	}
	used := a.imageBytes(w.ID)
	if used+len(w.Image.Data) > widget.MaxImagesBytes {
		return fmt.Errorf("this conversation's images take %s, and this one would pass the %d MB limit; replace an earlier image by its id instead", fmt.Sprintf("%.1f MB", float64(used)/(1<<20)), widget.MaxImagesBytes>>20)
	}
	return nil
}

func storeWidgetImage(dir string, w *widget.Widget) {
	if dir == "" {
		return
	}
	p := filepath.Join(dir, w.ID)
	if w.Image == nil {
		_ = os.Remove(p)
		return
	}
	if err := os.MkdirAll(dir, 0o700); err != nil {
		log.Printf("save widget image: %v", err)
		return
	}
	if err := os.WriteFile(p, w.Image.Data, 0o600); err != nil {
		log.Printf("save widget image: %v", err)
	}
}

func loadWidgetImage(dir string, roots []string, w *widget.Widget) error {
	if dir != "" {
		if data, err := os.ReadFile(filepath.Join(dir, w.ID)); err == nil && w.Image.Load(data) == nil {
			return nil
		}
	}
	return readImageWithin(w.Image, roots)
}

func imageRoots(m Meta, store string) []string {
	roots := []string{m.Cwd, m.Worktree, os.TempDir(), store}
	if runtime.GOOS != "windows" {
		roots = append(roots, "/tmp")
	}
	return slices.DeleteFunc(roots, func(r string) bool { return r == "" })
}

func readImageWithin(im *widget.Image, roots []string) error {
	for _, r := range roots {
		if within(r, im.Path) {
			return im.Read()
		}
	}
	return fmt.Errorf("image: %s is outside the folders this session can show images from: %s", im.Path, strings.Join(roots, ", "))
}

const imageCardInset = 40

func (f *focusView) imageWidget(w *widget.Widget) *caution.Node {
	im := w.Image
	avail := 640.0
	if f.v.s != nil {
		avail = max(120, f.inlineW()-imageCardInset)
	}
	iw, ih := imageFit(float64(im.W), float64(im.H), avail, im.MaxHeight)
	img := caution.Image(imageSrc(im, -1)).W(iw).H(ih).Anchor(fill())
	f.v.playGIF(img, im)
	open := caution.Glass().Anchor(fill()).Tip("Open larger").OnPick(func(_, _ float64, _ *caution.Node) { f.v.openImage(w) })
	col := caution.VStack().Gap(6).Kids(caution.Panel().W(iw).H(ih).Kids(img, open))
	if im.Caption != "" {
		col.Add(wtext(im.Caption, 12, "$inkDim", false))
	}
	return col
}

func (v *View) openImage(w *widget.Widget) {
	im := w.Image
	vw, vh := 1200.0, 800.0
	if v.s != nil {
		vw, vh = v.s.Viewport()
	}
	title := w.Title
	if title == "" {
		title = im.Caption
	}
	if title == "" {
		title = filepath.Base(im.Path)
	}
	iw, ih := imageFit(float64(im.W), float64(im.H), max(120, vw-120), max(80, vh-200))
	img := caution.Image(imageSrc(im, -1)).W(iw).H(ih).Anchor(caution.A{CenterX: px(0), Top: px(16)})
	v.playGIF(img, im)
	v.showDialog(caution.Dialog(title).CardSize(max(320, iw+40), ih+110).Kids(img,
		caution.HStack().Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Close").OnClick(v.closeDialog))))
}

type gifPlayer struct {
	v      *View
	img    *caution.Node
	srcs   []string
	delays []time.Duration
	i      int
}

func (v *View) playGIF(img *caution.Node, im *widget.Image) {
	if v.s == nil || im.Type != "image/gif" {
		return
	}
	go func() {
		anim, err := imageFrames(im)
		if err != nil || len(anim.frames) < 2 {
			return
		}
		p := &gifPlayer{v: v, img: img, delays: anim.delays, srcs: make([]string, len(anim.frames))}
		for i := range p.srcs {
			p.srcs[i] = imageSrc(im, i)
		}
		v.s.Update(func() {
			v.s.Preload(p.srcs...)
			p.img.SetSrc(p.srcs[0])
			p.after(p.delays[0])
		})
	}()
}

func (p *gifPlayer) after(d time.Duration) {
	time.AfterFunc(d, func() { p.v.s.Update(p.step) })
}

func (p *gifPlayer) step() {
	select {
	case <-p.v.s.Done():
		return
	default:
	}
	if !under(p.img, p.v.root) {
		return
	}
	if !p.v.s.Visible() {
		p.after(busyHidden)
		return
	}
	p.i = (p.i + 1) % len(p.srcs)
	p.img.SetSrc(p.srcs[p.i])
	p.after(p.delays[p.i])
}

func under(n, top *caution.Node) bool {
	for ; n != nil; n = n.Parent() {
		if n == top {
			return true
		}
	}
	return false
}

func readRemoteImage(m Meta, im *widget.Image) error {
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	hh := hosts.get(m.Host)
	info, err := hh.Info(ctx)
	if err != nil {
		return fmt.Errorf("image: %v", err)
	}
	real := func(p string) string {
		if r, err := hh.RealPath(ctx, p); err == nil {
			return r
		}
		return path.Clean(p)
	}
	target := real(im.Path)
	var roots []string
	for _, r := range []string{m.Cwd, m.Worktree, info.Temp, "/tmp"} {
		if r != "" {
			roots = append(roots, r)
		}
	}
	ok := false
	for _, r := range roots {
		rr := real(r)
		if target == rr || strings.HasPrefix(target, strings.TrimSuffix(rr, "/")+"/") {
			ok = true
			break
		}
	}
	if !ok {
		return fmt.Errorf("image: %s is outside the folders this session can show images from on %s: %s", im.Path, m.Host, strings.Join(roots, ", "))
	}
	st, err := hh.Stat(ctx, target)
	if err != nil {
		return fmt.Errorf("image: %v", err)
	}
	if st.Dir {
		return fmt.Errorf("image: %s is a folder", im.Path)
	}
	if st.Size > widget.MaxImageBytes {
		return fmt.Errorf("image: %s is too large to show; images up to %d MB can be shown", im.Path, widget.MaxImageBytes>>20)
	}
	data, err := hh.ReadFile(ctx, target, widget.MaxImageBytes+1)
	if err != nil {
		return fmt.Errorf("image: %v", err)
	}
	if err := im.Load(data); err != nil {
		return fmt.Errorf("image: %s %v", im.Path, err)
	}
	return nil
}
