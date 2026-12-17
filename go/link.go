package main

import (
	"bufio"
	"fmt"
	"log"
	"maps"
	"net"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

const linkScheme = "switchboard"

type installLink struct {
	kind string
	id   string
}

var galleryID = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$`)

func parseInstallLink(raw string) (installLink, error) {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || u.Scheme != linkScheme {
		return installLink{}, fmt.Errorf("%q is not a switchboard:// link", raw)
	}
	if u.Host != "install" || strings.Trim(u.Path, "/") != "" {
		return installLink{}, fmt.Errorf("switchboard://%s is not a link Switchboard knows", u.Host+u.Path)
	}
	q := u.Query()
	var l installLink
	for _, k := range []string{"theme", "animation"} {
		switch vs := q[k]; {
		case len(vs) == 0:
		case l.kind != "" || len(vs) > 1:
			return installLink{}, fmt.Errorf("an install link names one theme or one animation")
		default:
			l = installLink{kind: k, id: vs[0]}
		}
	}
	if l.kind == "" {
		return installLink{}, fmt.Errorf("an install link needs ?theme=<id> or ?animation=<id>")
	}
	if !galleryID.MatchString(l.id) {
		return installLink{}, fmt.Errorf("%q is not a gallery id", l.id)
	}
	return l, nil
}

func linkArg(args []string) string {
	for _, a := range args {
		if strings.HasPrefix(a, linkScheme+"://") {
			return a
		}
	}
	return ""
}

func linkSocket(statePath string) string { return filepath.Join(filepath.Dir(statePath), "link.sock") }

func sendLink(statePath, link string) bool {
	c, err := net.DialTimeout("unix", linkSocket(statePath), 2*time.Second)
	if err != nil {
		return false
	}
	defer c.Close()
	_ = c.SetDeadline(time.Now().Add(2 * time.Second))
	if _, err := fmt.Fprintln(c, link); err != nil {
		return false
	}
	ok, _ := bufio.NewReader(c).ReadString('\n')
	return strings.TrimSpace(ok) == "ok"
}

func (h *Hub) listenLinks(statePath string) {
	path := linkSocket(statePath)
	_ = os.Remove(path)
	l, err := net.Listen("unix", path)
	if err != nil {
		log.Printf("install links from other processes: %v", err)
		return
	}
	_ = os.Chmod(path, 0o600)
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			go func() {
				defer c.Close()
				_ = c.SetDeadline(time.Now().Add(5 * time.Second))
				line, err := bufio.NewReader(c).ReadString('\n')
				if err != nil && line == "" {
					return
				}
				h.openLink(line)
				fmt.Fprintln(c, "ok")
			}()
		}
	}()
}

func (h *Hub) startLinks(statePath, first string) {
	if err := platform.ListenForURLs(linkScheme); err != nil {
		log.Printf("register %s:// links: %v", linkScheme, err)
	}
	platform.OnOpenURL(h.openLink)
	if statePath != "" {
		h.listenLinks(statePath)
	}
	h.openLink(first)
}

func (h *Hub) openLink(raw string) {
	if raw == "" {
		return
	}
	l, err := parseInstallLink(raw)
	if err != nil {
		log.Print(err)
		return
	}
	h.mu.Lock()
	h.link = &l
	h.mu.Unlock()
	h.each(func(v *View) { v.s.Update(func() { v.showLink(l) }) })
}

func (h *Hub) takeLink() *installLink {
	h.mu.Lock()
	defer h.mu.Unlock()
	l := h.link
	h.link = nil
	return l
}

func (v *View) showLink(l installLink) {
	v.hub.takeLink()
	tab := map[string]string{"theme": "Appearance", "animation": "Animations"}[l.kind]
	if v.settings == nil {
		v.openSettings()
	}
	s := v.settings
	s.link = &l
	s.linkPreviewed = false
	loadGallery(true, s.galleryLoaded)
	if i := settingsTabIndex(tab); i != s.tab {
		s.pick(i)
		return
	}
	s.show()
}

func (p *settingsPane) linked(tab string) {
	kind := map[string]string{"Appearance": "theme", "Animations": "animation"}[tab]
	id, ok := p.linkFor(kind)
	if !ok {
		return
	}
	p.body.Add(caution.Panel().H(10))
	g, _, _ := galleryNow()
	switch {
	case g == nil:
		p.linkMissing(kind, id)
	case kind == "theme":
		p.linkedTheme(g)
	default:
		p.linkedSprite(g)
	}
}

func (p *settingsPane) linkFor(kind string) (string, bool) {
	l := p.s.link
	if l == nil || l.kind != kind {
		return "", false
	}
	return l.id, true
}

func (p *settingsPane) linkMissing(what, id string) {
	g, loading, err := galleryNow()
	text := fmt.Sprintf("The link names the %s %q, which is not in the gallery.", what, id)
	if g == nil && err != nil && !loading {
		text = fmt.Sprintf("Could not load the gallery to find the %s %q: %v", what, id, err)
	} else if loading {
		text = fmt.Sprintf("Looking for the %s %q in the gallery.", what, id)
	}
	p.body.Add(caution.Label(text).FontSize(12).Color("$inkDim").Wrap())
	p.body.Add(caution.Panel().H(12))
}

func (p *settingsPane) linkedCard(preview *caution.Node, h float64, byline *caution.Node) {
	p.body.Add(caution.Label("From a link").FontSize(12).Weight(600).Color("$inkDim").H(24))
	p.body.Add(caution.Panel().H(h+galleryTextH+24).Radius(8).Bg("$panelAlt").Border("$accent", 2).Kids(
		preview, byline))
	p.body.Add(caution.Panel().H(16))
}

func (p *settingsPane) linkedTheme(g *gallery) {
	id, ok := p.linkFor("theme")
	if !ok {
		return
	}
	s, v := p.s, p.s.v
	i := slices.IndexFunc(g.Themes, func(t galleryTheme) bool { return t.ID == id })
	if i < 0 {
		p.linkMissing("theme", id)
		return
	}
	t := g.Themes[i]
	if !s.linkPreviewed {
		s.linkPreviewed = true
		if s.preview != t.ID {
			s.togglePreview(t)
		}
	}
	p.linkedCard(themePreview(t.Tokens).Anchor(caution.A{Left: px(12), Right: px(12), Top: px(12)}), themeCardH,
		galleryByline(t.Name, t.Author, 12, 10, themeInstalled(p.set, t), func() {
			s.preview, s.link = "", nil
			saveTheme(v.hub, t.themeDef)
			s.noteShareOn("Appearance", "Installed "+t.Name+".", nil)
		}))
}

func (p *settingsPane) linkedSprite(g *gallery) {
	id, ok := p.linkFor("animation")
	if !ok {
		return
	}
	s, v := p.s, p.s.v
	i := slices.IndexFunc(g.Sprites, func(sp gallerySprite) bool { return sp.ID == id })
	if i < 0 {
		p.linkMissing("animation", id)
		return
	}
	sp := g.Sprites[i]
	set := p.set
	set.Sprites = maps.Clone(set.Sprites)
	if set.Sprites == nil {
		set.Sprites = map[string]SpriteDef{}
	}
	set.Sprites[sp.Name] = sp.Def
	img := caution.Image(spriteFrame(set, sp.Name, sp.Def.Still)).W(spriteW * 3).H(spriteH * 3).Anchor(caution.A{CenterX: px(0), Top: px(16)})
	if n := len(sp.Def.Frames); n > 1 && !reduceMotion() {
		if v.s != nil {
			var urls []string
			for i := range n {
				urls = append(urls, spriteFrame(set, sp.Name, i))
			}
			v.s.Preload(urls...)
		}
		s.animFrames = append(s.animFrames, func(tick int) { img.SetSrc(spriteFrame(set, sp.Name, tick%n)) })
	}
	p.linkedCard(img, spriteCardH-24, galleryByline(sp.Name, sp.Author, 12, 10, spriteInstalled(p.set, sp), func() {
		s.link = nil
		saveSprite(v.hub, sp.Name, sp.Def)
		s.noteShareOn("Animations", "Installed "+sp.Name+" and turned it on.", nil)
	}))
}
