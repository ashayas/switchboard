package main

import (
	"bytes"
	"encoding/json"
	"image"
	"image/color"
	"image/gif"
	"image/png"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"switchboard/widget"
)

func pngBytes(t *testing.T, w, h int) []byte {
	t.Helper()
	img := image.NewNRGBA(image.Rect(0, 0, w, h))
	for i := range img.Pix {
		img.Pix[i] = byte(i * 42)
	}
	var b bytes.Buffer
	if err := png.Encode(&b, img); err != nil {
		t.Fatal(err)
	}
	return b.Bytes()
}

func gifBytes(t *testing.T, delays ...int) []byte {
	t.Helper()
	pal := color.Palette{color.Black, color.White, color.RGBA{0xff, 0, 0, 0xff}}
	g := &gif.GIF{Config: image.Config{ColorModel: pal, Width: 4, Height: 2}}
	for i, d := range delays {
		f := image.NewPaletted(image.Rect(0, 0, 4, 2), pal)
		f.SetColorIndex(i%4, 0, uint8(i%3))
		g.Image = append(g.Image, f)
		g.Delay = append(g.Delay, d)
	}
	var b bytes.Buffer
	if err := gif.EncodeAll(&b, g); err != nil {
		t.Fatal(err)
	}
	return b.Bytes()
}

func writeFile(t *testing.T, name string, data []byte) string {
	t.Helper()
	p := filepath.Join(t.TempDir(), name)
	if err := os.WriteFile(p, data, 0o644); err != nil {
		t.Fatal(err)
	}
	return p
}

func imageArgs(t *testing.T, path, rest string) map[string]any {
	t.Helper()
	p, _ := json.Marshal(path)
	return widgetArgs(t, `{"kind":"image","image":{"path":`+string(p)+rest+`}}`)
}

func fetch(t *testing.T, src string) (int, []byte) {
	t.Helper()
	rec := httptest.NewRecorder()
	http.DefaultServeMux.ServeHTTP(rec, httptest.NewRequest("GET", src, nil))
	return rec.Code, rec.Body.Bytes()
}

func TestTheGuideEntryForEarthStillShowsAfterItsFileIsDeleted(t *testing.T) {
	a, _ := stubAgent(t)
	data := pngBytes(t, 6, 4)
	p := writeFile(t, "earth.png", data)
	res, err := a.ShowWidget(imageArgs(t, p, `,"caption":"Mostly harmless"`))
	if err != nil || res != "shown w1" {
		t.Fatalf("show gave %q, %v", res, err)
	}
	if err := os.Remove(p); err != nil {
		t.Fatal(err)
	}
	im := a.Snapshot().Entries[0].Widget.Image
	if !bytes.Equal(im.Data, data) || im.W != 6 || im.H != 4 || im.Caption != "Mostly harmless" {
		t.Fatalf("the widget kept %d bytes at %dx%d, caption %q", len(im.Data), im.W, im.H, im.Caption)
	}
	code, body := fetch(t, imageSrc(im, -1))
	if code != 200 || !bytes.Equal(body, data) {
		t.Fatalf("serving it gave %d with %d bytes", code, len(body))
	}
}

func TestTheImageWidgetRefusesAnythingThatIsNotASmallImage(t *testing.T) {
	a, _ := stubAgent(t)
	towel := writeFile(t, "towel.txt", []byte("Don't Panic"))
	if _, err := a.ShowWidget(imageArgs(t, towel, "")); err == nil || !strings.Contains(err.Error(), "not a PNG, JPEG, GIF or WebP image") {
		t.Fatalf("a text file gave %v", err)
	}
	if _, err := a.ShowWidget(imageArgs(t, filepath.Join(t.TempDir(), "vogon-poetry.png"), "")); err == nil {
		t.Fatal("a missing file was shown")
	}
	big := writeFile(t, "deep-thought.png", append(pngBytes(t, 2, 2), make([]byte, widget.MaxImageBytes)...))
	if _, err := a.ShowWidget(imageArgs(t, big, "")); err == nil || !strings.Contains(err.Error(), "10.0 MB") {
		t.Fatalf("a file over 10 MB gave %v", err)
	}
	if n := len(a.Snapshot().Entries); n != 0 {
		t.Fatalf("refused images made %d entries", n)
	}
}

func TestAConversationKeepsAtMost64MBOfImages(t *testing.T) {
	a, _ := stubAgent(t)
	p := writeFile(t, "heart-of-gold.png", append(pngBytes(t, 2, 2), make([]byte, widget.MaxImageBytes-1024)...))
	for i := range 6 {
		if _, err := a.ShowWidget(imageArgs(t, p, "")); err != nil {
			t.Fatalf("image %d: %v", i+1, err)
		}
	}
	if _, err := a.ShowWidget(imageArgs(t, p, "")); err == nil || !strings.Contains(err.Error(), "64 MB") {
		t.Fatalf("a seventh 10 MB image gave %v", err)
	}
	if res, err := a.ShowWidget(widgetArgs(t, `{"id":"w2","kind":"image","image":{"path":"`+p+`"}}`)); err != nil || res != "updated w2" {
		t.Fatalf("replacing an image at the limit gave %q, %v", res, err)
	}
}

func TestAnImageComesBackAfterARestartWithItsFileGone(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	state := filepath.Join(settledDir(t), "state.json")
	h := newHub(nil, state)
	a := wallSession(t, h, Meta{Title: "Zaphod", Cwd: "/tmp/heart-of-gold"})
	data := gifBytes(t, 10, 20)
	p := writeFile(t, "improbability.gif", data)
	input := map[string]any{"kind": "image", "image": map[string]any{"path": p, "caption": "Infinite Improbability Drive"}}
	if _, err := a.ShowWidget(input); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(p); err != nil {
		t.Fatal(err)
	}
	lines := []map[string]any{
		{"type": "user", "message": map[string]any{"role": "user", "content": "Show the drive"}},
		{"type": "assistant", "message": map[string]any{"content": []any{map[string]any{"type": "tool_use", "id": "t1", "name": widgetToolFull, "input": input}}}},
		{"type": "user", "message": map[string]any{"content": []any{map[string]any{"type": "tool_result", "tool_use_id": "t1", "content": "shown w1"}}}},
	}
	var b bytes.Buffer
	for _, l := range lines {
		j, _ := json.Marshal(l)
		b.Write(j)
		b.WriteByte('\n')
	}
	dir := claudeProjectDir(a.Meta.Cwd)
	_ = os.MkdirAll(dir, 0o755)
	if err := os.WriteFile(filepath.Join(dir, a.Meta.ID+".jsonl"), b.Bytes(), 0o644); err != nil {
		t.Fatal(err)
	}

	back := newAgent(newHub(nil, state), a.Meta)
	claudeDriver{}.history(back)
	es := back.Snapshot().Entries
	if len(es) != 2 || es[1].Kind != EntryWidget {
		t.Fatalf("after the restart there are %d entries", len(es))
	}
	if im := es[1].Widget.Image; !bytes.Equal(im.Data, data) || im.Caption != "Infinite Improbability Drive" {
		t.Fatalf("the image came back with %d bytes and caption %q", len(im.Data), im.Caption)
	}

	h.Remove(a, false)
	if _, err := os.Stat(imageStoreDir(h, a.Meta.ID)); !os.IsNotExist(err) {
		t.Fatalf("removing the session kept its images: %v", err)
	}
}

func TestAnAnimatedGIFPlaysWithItsOwnFrameTimings(t *testing.T) {
	var im widget.Image
	if err := im.Load(gifBytes(t, 10, 25, 0)); err != nil {
		t.Fatal(err)
	}
	anim, err := imageFrames(&im)
	if err != nil {
		t.Fatal(err)
	}
	want := []time.Duration{100 * time.Millisecond, 250 * time.Millisecond, 100 * time.Millisecond}
	if len(anim.delays) != 3 || anim.delays[0] != want[0] || anim.delays[1] != want[1] || anim.delays[2] != want[2] {
		t.Fatalf("delays %v, want %v", anim.delays, want)
	}
	code, body := fetch(t, imageSrc(&im, 2))
	if code != 200 {
		t.Fatalf("frame 2 gave %d", code)
	}
	if _, err := png.Decode(bytes.NewReader(body)); err != nil {
		t.Fatalf("frame 2 is not a PNG: %v", err)
	}
	if code, _ := fetch(t, imageSrc(&im, 3)); code != 404 {
		t.Fatalf("a frame past the end gave %d", code)
	}
}

func TestAnImageFitsTheConversationAndKeepsItsShape(t *testing.T) {
	cases := []struct{ pw, ph, avail, maxH, w, h float64 }{
		{2880, 1800, 720, 480, 720, 450},
		{400, 300, 720, 480, 400, 300},
		{1000, 2000, 720, 480, 240, 480},
		{4200, 42, 420, 480, 420, 4.2},
	}
	for _, c := range cases {
		if w, h := imageFit(c.pw, c.ph, c.avail, c.maxH); w != c.w || h != c.h {
			t.Errorf("%vx%v in %v by %v fit to %vx%v, want %vx%v", c.pw, c.ph, c.avail, c.maxH, w, h, c.w, c.h)
		}
	}
}

func TestTheDispatchersShowWidgetOffersImages(t *testing.T) {
	w, m := uiToolsFixture(t)
	m.base, m.disp, m.tokens, m.byAgent = "http://x/mcp/", "disp", map[string]*Agent{}, map[*Agent]string{}
	w.h.mcp = m
	session := strings.TrimPrefix(m.sessionURL(w.arthur), "http://x")
	for _, path := range []string{"/mcp/disp", session} {
		res, _ := rpc(t, m, path, "tools/list", nil)["result"].(map[string]any)
		tools, _ := res["tools"].([]any)
		var props map[string]any
		for _, x := range tools {
			if tool, _ := x.(map[string]any); tool["name"] == widgetTool {
				schema, _ := tool["inputSchema"].(map[string]any)
				props, _ = schema["properties"].(map[string]any)
			}
		}
		kind, _ := props["kind"].(map[string]any)
		var kinds []string
		for _, k := range kind["enum"].([]any) {
			kinds = append(kinds, k.(string))
		}
		if !slices.Contains(kinds, "image") || props["image"] == nil {
			t.Fatalf("%s lists show_widget kinds %q, image schema %v", path, kinds, props["image"])
		}
	}
}

func TestTheImageWidgetRefusesAFileOutsideTheSessionsFolders(t *testing.T) {
	a, _ := stubAgent(t)
	outside, err := filepath.Abs("icon.png")
	if err != nil {
		t.Fatal(err)
	}
	_, err = a.ShowWidget(imageArgs(t, outside, ""))
	if err == nil || !strings.Contains(err.Error(), "outside") || !strings.Contains(err.Error(), a.Meta.Cwd) {
		t.Fatalf("showing %s from a session in %s: %v, want a refusal naming the allowed folders", outside, a.Meta.Cwd, err)
	}
	link := filepath.Join(t.TempDir(), "heart-of-gold.png")
	if err := os.Symlink(outside, link); err != nil {
		t.Fatal(err)
	}
	if _, err := a.ShowWidget(imageArgs(t, link, "")); err == nil || !strings.Contains(err.Error(), "outside") {
		t.Fatalf("a link in the temp dir to %s was shown: %v", outside, err)
	}
}

func TestTheImageWidgetShowsAFileInTheSessionsFolderOrWorktree(t *testing.T) {
	a, _ := stubAgent(t)
	here, _ := filepath.Abs(".")
	a.Meta.Cwd = here
	if _, err := a.ShowWidget(imageArgs(t, filepath.Join(here, "icon.png"), "")); err != nil {
		t.Fatalf("an image in the session's folder: %v", err)
	}
	b, _ := stubAgent(t)
	b.Meta.Cwd = filepath.Join(here, "platform")
	b.Meta.Worktree = here
	if _, err := b.ShowWidget(imageArgs(t, filepath.Join(here, "icon.png"), "")); err != nil {
		t.Fatalf("an image in the session's worktree: %v", err)
	}
}
