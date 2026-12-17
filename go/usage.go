package main

import (
	"encoding/json"
	"fmt"
	"maps"
	"math"
	"slices"
	"sort"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"
)

type Limits struct {
	Five       float64   `json:"five,omitempty"`
	Week       float64   `json:"week,omitempty"`
	FiveResets time.Time `json:"fiveResets,omitzero"`
	WeekResets time.Time `json:"weekResets,omitzero"`
	HasFive    bool      `json:"hasFive,omitempty"`
	HasWeek    bool      `json:"hasWeek,omitempty"`
	Read       time.Time `json:"read,omitzero"`
}

func (h *Hub) Limits() map[string]Limits {
	set := h.Settings()
	h.mu.Lock()
	out := maps.Clone(h.limits)
	h.mu.Unlock()
	maps.DeleteFunc(out, func(k string, _ Limits) bool { return !set.coversKey(k) })
	return out
}

func (h *Hub) setLimits(provider string, fn func(*Limits)) {
	h.mu.Lock()
	if h.limits == nil {
		h.limits = map[string]Limits{}
	}
	old := h.limits[provider]
	l := old
	fn(&l)
	changed := !l.same(old)
	l.Read = time.Now()
	h.limits[provider] = l
	delete(h.limitWhy, provider)
	h.mu.Unlock()
	if changed {
		go h.each(func(v *View) { v.limitsChanged() })
	}
}

func (l Limits) same(o Limits) bool {
	return l.Five == o.Five && l.Week == o.Week && l.HasFive == o.HasFive && l.HasWeek == o.HasWeek &&
		l.FiveResets.Equal(o.FiveResets) && l.WeekResets.Equal(o.WeekResets)
}

func sameLimits(a, b map[string]Limits) bool {
	return maps.EqualFunc(a, b, Limits.same)
}

func unixTime(v any) time.Time {
	if f, ok := v.(float64); ok && f > 0 {
		return time.Unix(int64(f), 0)
	}
	return time.Time{}
}

func claudeLimits(h *Hub, key string, m map[string]any) {
	info, _ := m["rate_limit_info"].(map[string]any)
	wins, _ := info["unifiedWindows"].(map[string]any)
	if wins == nil {
		return
	}
	h.setLimits(key, func(l *Limits) {
		if w, ok := wins["five_hour"].(map[string]any); ok {
			if u, ok := w["utilization"].(float64); ok {
				l.Five, l.HasFive = math.Round(u*1000)/10, true
			}
			if t := unixTime(w["resetsAt"]); !t.IsZero() {
				l.FiveResets = t
			}
		}
		if w, ok := wins["seven_day"].(map[string]any); ok {
			if u, ok := w["utilization"].(float64); ok {
				l.Week, l.HasWeek = math.Round(u*1000)/10, true
			}
			if t := unixTime(w["resetsAt"]); !t.IsZero() {
				l.WeekResets = t
			}
		}
	})
}

func claudeContext(a *Agent, msg map[string]any) {
	u, _ := msg["usage"].(map[string]any)
	if u == nil {
		return
	}
	n := 0
	for _, k := range []string{"input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"} {
		if f, ok := u[k].(float64); ok {
			n += int(f)
		}
	}
	if n > 0 {
		a.ctxUsed = n
	}
}

func claudeWindow(a *Agent, m map[string]any) {
	mu, _ := m["modelUsage"].(map[string]any)
	most := -1.0
	for _, v := range mu {
		e, _ := v.(map[string]any)
		in, _ := e["inputTokens"].(float64)
		cr, _ := e["cacheReadInputTokens"].(float64)
		cc, _ := e["cacheCreationInputTokens"].(float64)
		if w, ok := e["contextWindow"].(float64); ok && in+cr+cc > most {
			most = in + cr + cc
			a.ctxWindow = int(w)
		}
	}
}

func codexLimits(h *Hub, key string, raw json.RawMessage) {
	type window struct {
		UsedPercent *float64 `json:"usedPercent"`
		Mins        int      `json:"windowDurationMins"`
		ResetsAt    int64    `json:"resetsAt"`
	}
	var r struct {
		RateLimits struct {
			Primary   *window `json:"primary"`
			Secondary *window `json:"secondary"`
		} `json:"rateLimits"`
	}
	if json.Unmarshal(raw, &r) != nil {
		return
	}
	h.setLimits(key, func(l *Limits) {
		for i, w := range []*window{r.RateLimits.Primary, r.RateLimits.Secondary} {
			if w == nil || w.UsedPercent == nil {
				continue
			}
			week := w.Mins > 24*60 || (w.Mins == 0 && i == 1)
			var reset time.Time
			if w.ResetsAt > 0 {
				reset = time.Unix(w.ResetsAt, 0)
			}
			if week {
				l.Week, l.HasWeek = *w.UsedPercent, true
				if !reset.IsZero() {
					l.WeekResets = reset
				}
			} else {
				l.Five, l.HasFive = *w.UsedPercent, true
				if !reset.IsZero() {
					l.FiveResets = reset
				}
			}
		}
	})
}

func codexContext(a *Agent, params map[string]any) bool {
	tu, _ := params["tokenUsage"].(map[string]any)
	last, _ := tu["last"].(map[string]any)
	total, ok := last["totalTokens"].(float64)
	if !ok {
		return false
	}
	a.ctxUsed = int(total)
	if w, ok := tu["modelContextWindow"].(float64); ok && w > 0 {
		a.ctxWindow = int(w)
	}
	return true
}

func ctxPercent(used, window int) (int, bool) {
	if used <= 0 || window <= 0 {
		return 0, false
	}
	return min(100, used*100/window), true
}

func ctxText(used, window int) string {
	if p, ok := ctxPercent(used, window); ok {
		return fmt.Sprintf("context %d%%", p)
	}
	return ""
}

func (v *View) limitsChanged() { v.s.Update(v.drawLimits) }

func limitColor(p float64) string {
	switch {
	case p >= 90:
		return "$stFail"
	case p >= 70:
		return "$stNeed"
	}
	return "$inkDim"
}

const (
	limitBarW     = 32
	limitLabelGap = 5
	limitGroupGap = 10
	limitRowGap   = 2
)

func limitBar(window string, used float64, resets, now time.Time) (float64, string) {
	tip := fmt.Sprintf("%s window %.0f%% used", window, used)
	if r := resetText(resets, now); r != "" {
		tip += ", " + r
	}
	return min(1, max(0, used/100)), tip
}

func limitMeter(label, window string, used float64, resets time.Time) *caution.Node {
	g := newLimitGauge(label)
	g.show(window, used, resets, time.Now())
	return g.row
}

type limitGauge struct {
	row, bar, fill, pct *caution.Node
}

func newLimitGauge(label string) *limitGauge {
	g := &limitGauge{
		bar:  caution.Panel().W(limitBarW).H(5).Radius(2.5).Bg("$edgeSoft"),
		fill: caution.Panel().H(5).Radius(2.5).Anchor(caution.A{Left: px(0), CenterY: px(0)}),
		pct:  caution.Label("").FontSize(11).Mono(),
	}
	g.row = caution.HStack().Gap(limitLabelGap).Align("center").Kids(
		caution.Label(label).FontSize(12).Color("$inkFaint"), g.bar, g.pct)
	return g
}

func (g *limitGauge) show(window string, used float64, resets, now time.Time) {
	fill, tip := limitBar(window, used, resets, now)
	color := limitColor(used)
	setChanged(g.row, "tip", tip)
	setChanged(g.bar, "tip", tip)
	w := limitBarW * fill
	setKid(g.bar, g.fill, w > 0)
	setChanged(g.fill, "width", max(math.Round(w*2)/2, 2.5))
	setChanged(g.fill, "bg", color)
	setChanged(g.pct, "text", limitPct(used))
	setChanged(g.pct, "color", color)
}

func setChanged(n *caution.Node, k string, v any) {
	if n.Prop(k) != v {
		n.SetProp(k, v)
	}
}

func resetText(resets, now time.Time) string {
	if resets.IsZero() {
		return ""
	}
	return "resets " + uiResets(resets, now)
}

func limitPct(used float64) string { return fmt.Sprintf("%.0f%%", used) }

func limitMeterW(label string, used float64) float64 {
	return textW(label, 12, false) + 2*limitLabelGap + limitBarW + textW(limitPct(used), 11, true)
}

func worstLimit(all map[string]Limits) (string, float64) {
	label, worst := "", -1.0
	for _, p := range limitKeys(all) {
		l, ok := all[p]
		if !ok {
			continue
		}
		if l.HasFive && l.Five > worst {
			label, worst = limitName(p)+" 5h", l.Five
		}
		if l.HasWeek && l.Week > worst {
			label, worst = limitName(p)+" 7d", l.Week
		}
	}
	return label, worst
}

func (v *View) chipLabel() (string, float64) {
	if label, used := worstLimit(v.hub.Limits()); label != "" {
		return label, used
	}
	return "Usage", -1
}

func (v *View) measureChip() {
	label, used := v.chipLabel()
	v.chipW = textW(label, 12, false) + 2*controlPadX
	if used >= 0 {
		v.chipW += limitBarW + textW(limitPct(used), 11, true) + 2*limitLabelGap
	}
}

type chipKey struct {
	label   string
	used, w float64
}

func (v *View) drawChip() *caution.Node {
	label, used := v.chipLabel()
	key := chipKey{label, used, v.chipW}
	if v.chip != nil && key == v.chipKey {
		return v.chip
	}
	v.chipKey = key
	row := caution.HStack().Gap(limitLabelGap).Align("center").Anchor(caution.A{Left: px(controlPadX), CenterY: px(0)}).Kids(
		caution.Label(label).FontSize(12).Color("$inkDim"))
	tip := "Usage limits"
	if used >= 0 {
		fill, _ := limitBar("", used, time.Time{}, time.Now())
		bar := caution.Panel().W(limitBarW).H(5).Radius(2.5).Bg("$edgeSoft")
		if w := limitBarW * fill; w > 0 {
			bar.Add(caution.Panel().W(max(w, 2.5)).H(5).Radius(2.5).Bg(limitColor(used)).Anchor(caution.A{Left: px(0), CenterY: px(0)}))
		}
		row.Add(bar)
		row.Add(caution.Label(limitPct(used)).FontSize(11).Mono().Color(limitColor(used)))
	}
	v.chip = caution.Panel().W(v.chipW).H(28).Radius(6).Bg("$panelAlt").Border("$edgeSoft", 1).Kids(
		row,
		caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(tip).OnPick(func(_, _ float64, _ *caution.Node) { v.openUsage() }),
	)
	return v.chip
}

func (v *View) openUsage() {
	box := caution.VStack().Gap(12).Align("stretch").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)})
	h := 110.0
	all := v.hub.Limits()
	now := time.Now()
	for _, p := range limitKeys(all) {
		l, ok := all[p]
		if !ok || (!l.HasFive && !l.HasWeek) {
			continue
		}
		box.Add(caution.Label(limitName(p)).FontSize(12).Weight(600).Color("$ink"))
		h += 30
		for _, m := range []struct {
			has    bool
			window string
			used   float64
			resets time.Time
		}{{l.HasFive, "5-hour", l.Five, l.FiveResets}, {l.HasWeek, "Weekly", l.Week, l.WeekResets}} {
			if !m.has {
				continue
			}
			box.Add(caution.HStack().Gap(10).Align("center").Kids(
				limitMeter(m.window, m.window, m.used, m.resets), caution.Label(resetText(m.resets, now)).FontSize(12).Color("$inkFaint")))
			h += 30
		}
	}
	v.showDialog(caution.Dialog("Usage").CardSize(380, h).Kids(box,
		caution.Button("Done").Primary().Anchor(caution.A{Right: px(20), Bottom: px(16)}).OnClick(v.closeDialog)))
}

type limitGroup struct {
	name, noFive, noWeek *caution.Node
	five, week           *limitGauge
	cells                []*caution.Node
}

type limitSize struct{ name, five, week float64 }

func newLimitGroup() *limitGroup {
	return &limitGroup{name: caution.Label("").FontSize(12).Color("$inkFaint"), five: newLimitGauge("5h"), week: newLimitGauge("7d"),
		noFive: caution.Panel(), noWeek: caution.Panel()}
}

func (g *limitGroup) show(key string, l Limits, now time.Time) limitSize {
	setChanged(g.name, "text", limitName(key))
	size := limitSize{name: textW(limitName(key), 12, false)}
	g.cells = []*caution.Node{g.name, g.noFive, g.noWeek}
	if l.HasFive {
		g.five.show("5-hour", l.Five, l.FiveResets, now)
		g.cells[1] = g.five.row
		size.five = limitMeterW("5h", l.Five)
	}
	if l.HasWeek {
		g.week.show("Weekly", l.Week, l.WeekResets, now)
		g.cells[2] = g.week.row
		size.week = limitMeterW("7d", l.Week)
	}
	return size
}

func limitColumns(n int) [][]int {
	per := 1
	if n >= 3 {
		per = 2
	}
	var cols [][]int
	for i := 0; i < n; i += per {
		var col []int
		for j := i; j < min(i+per, n); j++ {
			col = append(col, j)
		}
		cols = append(cols, col)
	}
	return cols
}

func limitColumn(sizes []limitSize) float64 {
	var name, five, week float64
	for _, s := range sizes {
		name, five, week = max(name, s.name), max(five, s.five), max(week, s.week)
	}
	return name + five + week + 2*limitGroupGap
}

func limitsWidth(sizes []limitSize) float64 {
	cols := limitColumns(len(sizes))
	w := float64(max(len(cols)-1, 0)) * limitsGap
	for _, col := range cols {
		var in []limitSize
		for _, i := range col {
			in = append(in, sizes[i])
		}
		w += limitColumn(in)
	}
	return w
}

func (v *View) drawLimits() {
	all := v.hub.Limits()
	now := time.Now()
	drawn := map[string]*limitGroup{}
	var groups []*limitGroup
	var sizes []limitSize
	for _, p := range limitKeys(all) {
		l, ok := all[p]
		if !ok || (!l.HasFive && !l.HasWeek) {
			continue
		}
		g := v.limitDrawn[p]
		if g == nil {
			g = newLimitGroup()
		}
		drawn[p] = g
		sizes = append(sizes, g.show(p, l, now))
		groups = append(groups, g)
	}
	v.limitDrawn = drawn
	var cols []*caution.Node
	for i, col := range limitColumns(len(groups)) {
		if i == len(v.limitColNodes) {
			v.limitColNodes = append(v.limitColNodes, caution.Grid([]caution.GridCol{{}, {}, {}}).ColGap(limitGroupGap).RowGap(limitRowGap))
		}
		var kids []*caution.Node
		for _, j := range col {
			kids = append(kids, groups[j].cells...)
		}
		setKids(v.limitColNodes[i], kids)
		cols = append(cols, v.limitColNodes[i])
	}
	w := limitsWidth(sizes)
	moved := !slices.Equal(cols, v.limitCols) || w != v.limitsW
	v.limitCols, v.limitsW = cols, w
	if v.header == nil || v.s == nil {
		return
	}
	if w, _ := v.s.Viewport(); moved || v.headerLayout(w).fit().chip {
		v.fitHeader()
	}
}

func limitKeys(all map[string]Limits) []string {
	var out []string
	for _, p := range providers {
		if _, ok := all[p]; ok {
			out = append(out, p)
		}
		var more []string
		for k := range all {
			if strings.HasPrefix(k, p+"@") {
				more = append(more, k)
			}
		}
		sort.Strings(more)
		out = append(out, more...)
	}
	return out
}

func limitProvider(key string) string {
	p, _, _ := strings.Cut(key, "@")
	return p
}

func limitName(key string) string {
	p, rest, ok := strings.Cut(key, "@")
	if !ok {
		return providerName(p)
	}
	on, account, _ := strings.Cut(rest, "/")
	var where []string
	if on != "" {
		where = append(where, on)
	}
	if account != "" {
		where = append(where, account)
	}
	return providerName(p) + " (" + strings.Join(where, ", ") + ")"
}

func accountNamesOf(list []Account) []string {
	var out []string
	for _, a := range list {
		out = append(out, a.Name)
	}
	return out
}

func limitRow(l Limits, ok bool, why string, now time.Time) any {
	if !ok || (!l.HasFive && !l.HasWeek) {
		if why != "" {
			return map[string]any{"unknown": why}
		}
		return "unknown"
	}
	row := map[string]any{}
	if why != "" {
		row["last_read_failed"] = why
	}
	window := func(name string, has bool, used float64, resets time.Time) {
		if !has {
			return
		}
		if !resets.IsZero() && now.After(resets) {
			row[name+"_used_percent"] = 0
			return
		}
		row[name+"_used_percent"] = used
		if !resets.IsZero() {
			row[name+"_resets"] = resets.Local().Format(time.RFC3339)
		}
	}
	window("five_hour", l.HasFive, l.Five, l.FiveResets)
	window("weekly", l.HasWeek, l.Week, l.WeekResets)
	if !l.Read.IsZero() {
		row["read"] = l.Read.Local().Format(time.RFC3339)
	}
	return row
}
