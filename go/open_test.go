package main

import (
	"fmt"
	"net"
	"net/url"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	caution "github.com/nullentropy/caution"
	"github.com/nullentropy/caution/terminal/gfx"
	"github.com/nullentropy/caution/terminal/gpu/gputest"
	"github.com/nullentropy/caution/terminal/proto"
	"github.com/nullentropy/caution/terminal/render"
	"github.com/nullentropy/caution/terminal/text"
	"github.com/nullentropy/caution/terminal/ui"

	"switchboard/widget"
)

func longConversation(n int) []Entry {
	t0 := time.Date(2026, 11, 1, 9, 0, 0, 0, time.UTC)
	reply := "Here is where things stand. **Three sessions** are working, one is `waiting` on you.\n\n" +
		"- The parser session finished and its tests pass.\n- The docs session is reviewing `README.md`.\n- The rail session needs an answer.\n\n" +
		"I will check back when the next one finishes."
	tools := []string{"mcp__switchboard__list_sessions", "mcp__switchboard__send", "Bash", "Read", "mcp__switchboard__show_widget"}
	var es []Entry
	widgets := 0
	for i := 0; len(es) < n; i++ {
		switch i % 10 {
		case 0:
			es = append(es, Entry{Kind: EntryUser, Text: fmt.Sprintf("How are the sessions doing? (%d)", i)})
		case 1, 5, 8:
			es = append(es, Entry{Kind: EntryAssistant, Text: reply})
		case 9:
			if widgets < widget.MaxIDs {
				widgets++
				es = append(es, Entry{Kind: EntryWidget, Widget: sampleWidget(widgets)})
				continue
			}
			es = append(es, Entry{Kind: EntryAssistant, Text: reply})
		default:
			tool := tools[i%len(tools)]
			es = append(es, Entry{Kind: EntryTool, Tool: tool, Text: tool + " {\"session\":\"parser\"}",
				Detail: strings.Repeat("output line\n", 8), Rev: 1, Start: t0, End: t0.Add(2 * time.Second)})
		}
	}
	return es[:n]
}

func sampleWidget(i int) *widget.Widget {
	id := fmt.Sprintf("w%d", i)
	if i%2 == 0 {
		vals := make([]float64, 24)
		labels := make([]string, 24)
		for k := range vals {
			vals[k] = float64((k*7+i)%13 + 1)
			labels[k] = fmt.Sprint(k)
		}
		return &widget.Widget{ID: id, Kind: "chart", Title: "Turn times",
			Chart: &widget.Chart{Type: "bar", Labels: labels, Unit: "s", Series: []widget.Series{{Name: "turn", Values: vals}}}}
	}
	t := &widget.Table{Columns: []widget.Column{{Title: "Session"}, {Title: "State"}, {Title: "Files", Align: "right"}, {Title: "Branch", Mono: true}}}
	for k := range 8 {
		t.Rows = append(t.Rows, widget.Row{Cells: []string{fmt.Sprintf("session %d", k), "working", fmt.Sprint(k * 3), "feature/x"}})
	}
	return &widget.Widget{ID: id, Kind: "table", Title: "Sessions", Table: t}
}

type wakeConn struct{ c *websocket.Conn }

func (w wakeConn) ReadMessage() ([]byte, error) {
	_, b, err := w.c.ReadMessage()
	return b, err
}
func (w wakeConn) WriteMessage(b []byte) error { return w.c.WriteMessage(websocket.TextMessage, b) }
func (w wakeConn) Close() error                { return w.c.Close() }

type openRig struct {
	v      *View
	disp   *Agent
	others []*Agent
	cl     *proto.Session
	u      *ui.UI
	wake   chan struct{}
}

var (
	rigMount func(s *caution.Session) *caution.Node
	rigOnce  sync.Once
	rigAddr  string
)

func newOpenRig(t testing.TB, dispN, sessN int) *openRig {
	rigOnce.Do(func() {
		l, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		rigAddr = l.Addr().String()
		go func() {
			_ = caution.ServeListener(l, func(s *caution.Session) *caution.Node { return rigMount(s) }, caution.Options{})
		}()
	})
	r := &openRig{disp: &Agent{}, wake: make(chan struct{}, 1024)}
	r.disp.Meta.Title = "Dispatcher"
	r.disp.Entries = longConversation(dispN)
	for i := range 2 {
		a := &Agent{}
		a.Meta.Title = fmt.Sprintf("session %d", i)
		a.Entries = longConversation(sessN)
		r.others = append(r.others, a)
	}
	ready := make(chan *View, 1)
	hub := newHub(nil, "")
	hub.Dispatcher = r.disp
	hub.agents = r.others
	rigMount = func(s *caution.Session) *caution.Node {
		v := &View{s: s, hub: hub, tiles: map[*Agent]*tile{}, set: hub.Settings(), dState0: -1}
		root := v.build()
		v.showFocus(r.others[0])
		ready <- v
		return root
	}
	dev := gputest.New()
	rend, err := render.New(dev)
	if err != nil {
		t.Fatal(err)
	}
	r.u = ui.New()
	r.u.Measure = func(f gfx.Font, s string) *text.Run { return rend.Shaper.Shape(f, 2, s) }
	u := url.URL{Scheme: "ws", Host: rigAddr, Path: "/ws"}
	r.cl = proto.NewSession(r.u, proto.Config{
		URL:      u.String(),
		ViewSize: func() (int, int) { return 1400, 900 },
		Wake:     func() { r.wake <- struct{}{} },
		Fonts:    rend.Fonts,
		Dial: func(s string) (proto.Conn, error) {
			c, _, err := websocket.DefaultDialer.Dial(s, nil)
			if err != nil {
				return nil, err
			}
			return wakeConn{c}, nil
		},
	})
	select {
	case r.v = <-ready:
	case <-time.After(5 * time.Second):
		t.Fatal("the session never mounted")
	}
	r.settle()
	return r
}

func (r *openRig) frame() time.Duration {
	start := time.Now()
	r.u.BuildFrame(&gfx.DisplayList{}, 1400, 900)
	return time.Since(start)
}

func (r *openRig) settle() {
	for {
		select {
		case <-r.wake:
			r.cl.Pump()
		case <-time.After(50 * time.Millisecond):
			r.frame()
			return
		}
	}
}

type openTiming struct{ build, wire, apply, frame, total time.Duration }

func (r *openRig) open(a *Agent) openTiming {
	var tm openTiming
	done := make(chan struct{})
	start := time.Now()
	r.v.s.Update(func() {
		b := time.Now()
		r.v.switchTo(a)
		tm.build = time.Since(b)
		close(done)
	})
	<-done
	<-r.wake
	got := time.Now()
	r.cl.Pump()
	tm.apply = time.Since(got)
	tm.wire = got.Sub(start) - tm.build
	tm.frame = r.frame()
	tm.total = time.Since(start)
	r.settle()
	return tm
}

func BenchmarkOpenConversation(b *testing.B) {
	for _, n := range []int{50, 500, 2000} {
		r := newOpenRig(b, n, 50)
		b.Run(fmt.Sprintf("dispatcher/%d", n), func(b *testing.B) {
			var sum openTiming
			for b.Loop() {
				r.open(r.others[1])
				tm := r.open(r.disp)
				sum.build += tm.build
				sum.wire += tm.wire
				sum.apply += tm.apply
				sum.frame += tm.frame
				sum.total += tm.total
			}
			report(b, sum)
		})
		r2 := newOpenRig(b, 50, n)
		b.Run(fmt.Sprintf("session/%d", n), func(b *testing.B) {
			var sum openTiming
			for b.Loop() {
				r2.open(r2.others[1])
				tm := r2.open(r2.others[0])
				sum.build += tm.build
				sum.wire += tm.wire
				sum.apply += tm.apply
				sum.frame += tm.frame
				sum.total += tm.total
			}
			report(b, sum)
		})
	}
}

func report(b *testing.B, s openTiming) {
	n := float64(b.N) * 1e6
	b.ReportMetric(float64(s.build)/n, "build-ms")
	b.ReportMetric(float64(s.wire)/n, "wire-ms")
	b.ReportMetric(float64(s.apply)/n, "apply-ms")
	b.ReportMetric(float64(s.frame)/n, "frame-ms")
	b.ReportMetric(float64(s.total)/n, "open-ms")
}
