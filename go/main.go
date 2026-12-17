package main

import (
	"errors"
	"flag"
	"fmt"
	"log"
	"os"
	"os/signal"
	"path/filepath"
	"runtime"
	"strings"
	"syscall"
	"time"

	caution "github.com/nullentropy/caution"
	"github.com/nullentropy/caution/native"

	"switchboard/host"
	"switchboard/platform"
	"switchboard/update"
)

func main() {
	addr := flag.String("addr", "", `serve browsers on this address, such as ":8790" (127.0.0.1 unless a host is given), instead of opening a window`)
	tlsCert := flag.String("tls-cert", "", "with -addr, serve HTTPS with this certificate file instead of the self-signed one Switchboard makes")
	tlsKey := flag.String("tls-key", "", "the private key file for -tls-cert")
	claudeBin := flag.String("claude", "", "path to the claude binary (default: from PATH)")
	codexBin := flag.String("codex", "", "path to the codex binary (default: from PATH)")
	geminiBin := flag.String("gemini", "", "path to the gemini binary (default: from PATH)")
	statePath := flag.String("state", defaultStatePath(), "where the session list and settings are kept")
	demo := flag.Bool("demo", false, "fill the window with pretend sessions, to look at the UI; nothing is saved")
	demoN := flag.Int("demo-sessions", 7, "how many pretend sessions -demo starts")
	defaultUI := flag.Bool("default-ui", false, "use the default interface for this run instead of the saved one, and skip scripts (holding Shift at launch does the same on macOS and Windows)")
	galleryDir := flag.String("gallery", "", "check the theme and animation files in this gallery folder, write its index.json, and exit")
	flag.Parse()
	if *galleryDir != "" {
		if err := buildGalleryIndex(*galleryDir); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	}
	platform.PrepareApp()

	bins := map[string]string{"claude": *claudeBin, "codex": *codexBin, "gemini": *geminiBin}
	if *demo {
		*statePath = ""
		bins = map[string]string{"claude": "true", "codex": "true", "gemini": "true"}
	}
	link := linkArg(flag.Args())
	var lock *os.File
	if *statePath != "" {
		if link != "" && sendLink(*statePath, link) {
			return
		}
		lock = lockState(*statePath)
		defer lock.Close()
	}
	if !*demo {
		go host.EndOrphanMasters()
	}
	hub := newHub(bins, *statePath)
	var flushWindow func()
	if !*demo {
		startUpdates(hub, &flushWindow, lock)
	}
	skip := *defaultUI || platform.ShiftHeld()
	hub.bootUI(skip)
	hub.bootScripts(skip)
	go hub.loadCodexModels()
	go hub.loadClaudeModels()
	if !*demo {
		if err := hub.pickDispatcher(); err != nil {
			log.Print(err)
		}
		go hub.watchAgents()
	}
	if *demo {
		hub.runDemo(*demoN)
	} else {
		go hub.watchIdleHosts()
		go hub.watchCloud()
		go hub.watchWake()
		go hub.watchLoad()
		go hub.watchLimits()
		setCompactAfter()
		go hub.watchIdle()
	}
	if err := hub.startMCP(); err != nil {
		log.Fatalf("start the dispatcher's tool server: %v", err)
	}
	hub.Dispatcher.extraArgs = hub.dispatcherMCPArgs
	if !*demo {
		go hub.applyHosts()
		go hub.readCodexLimits("")
		go hub.watchUsage()
	}
	hub.flushReports()
	if *demo {
		hub.openLink(link)
	} else {
		hub.startLinks(*statePath, link)
	}
	time.AfterFunc(uiStartGrace, hub.uiStarted)
	time.AfterFunc(uiStartGrace, hub.scriptsStarted)
	defer hosts.closeAll()
	defer hub.StopAll()
	go func() {
		sig := make(chan os.Signal, 1)
		signal.Notify(sig, os.Interrupt, syscall.SIGTERM)
		<-sig
		hub.StopAll()
		hosts.closeAll()
		os.Exit(0)
	}()

	if *addr == "" || native.InBundle() {
		caution.ServeClient()
		windowed = true
		mount := mountView(hub, runtime.GOOS == "darwin")
		saved := hub.Settings()
		win := &windowSaver{hub: hub}
		flushWindow = win.flush
		w, h := windowSize(saved)
		err := native.Run(mount, native.Options{Title: "Switchboard", W: w, H: h, Maximized: saved.Maximized,
			OnWindow: win.note, AppID: "switchboard", CustomTitlebar: runtime.GOOS == "darwin", TitlebarStyle: "tall"})
		win.flush()
		if err != nil {
			log.Print(err)
		}
		return
	}

	b, err := newBrowserServer(*addr)
	if err != nil {
		log.Fatalf("-addr %s: %v", *addr, err)
	}
	if err := b.useTLS(*tlsCert, *tlsKey, filepath.Join(filepath.Dir(defaultStatePath()), "tls")); err != nil {
		log.Fatalf("-addr %s: %v", *addr, err)
	}
	log.Printf("switchboard listening; open %s", b.url())
	log.Printf("certificate SHA-256 fingerprint %s", b.fingerprint)
	platform.ReportStarted()
	waitForPortHeldByTheOldCopy(b.addr)
	log.Fatal(b.serve(mountView(hub, false)))
}

const lockWait = 2 * time.Second

func lockState(statePath string) *os.File {
	dir := filepath.Dir(statePath)
	path := filepath.Join(dir, "lock")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		log.Printf("lock %s: %v", path, err)
		return nil
	}
	f, err := platform.LockFile(path, lockWait)
	if errors.Is(err, platform.ErrLocked) {
		holder, _ := os.ReadFile(path)
		log.Fatalf("another Switchboard (pid %s) is already running on %s; exiting", strings.TrimSpace(string(holder)), dir)
	}
	if err != nil {
		log.Printf("lock %s: %v", path, err)
	}
	return f
}

func defaultStatePath() string {
	dir, err := os.UserConfigDir()
	if err != nil {
		dir = os.TempDir()
	}
	return filepath.Join(dir, "switchboard", "state.json")
}

func relaunchArgs(args []string) []string {
	var kept []string
	for _, a := range args {
		if linkArg([]string{a}) == "" {
			kept = append(kept, a)
		}
	}
	return kept
}

type installedButNotStarted struct {
	tag string
	err error
}

func (e installedButNotStarted) Error() string {
	where := ""
	if p := platform.LogPath(); p != "" {
		where = " Its log is at " + p + "."
	}
	return fmt.Sprintf("Switchboard %s is installed, but %v.%s Quit Switchboard and open it again", strings.TrimPrefix(e.tag, "v"), e.err, where)
}

func (e installedButNotStarted) Unwrap() error { return e.err }

func startUpdates(hub *Hub, flushWindow *func(), lock *os.File) {
	u := update.New(version, filepath.Join(filepath.Dir(defaultStatePath()), "update"))
	u.Progress = hub.updateProgress
	if _, ok := update.ParseTag(u.Version); !ok {
		return
	}
	root, exe, err := update.InstallRoot()
	if err != nil {
		log.Printf("update: find the install: %v", err)
		return
	}
	stagedTag := u.ReadyTag()
	if ok, err := u.AtLaunch(hub.Settings().UpdatesOff, root); err != nil {
		log.Printf("update: install %s at launch: %v", stagedTag, err)
		hub.setLaunchUpdateFailure(fmt.Sprintf("Switchboard could not install %s: %v. It is still running %s", strings.TrimPrefix(stagedTag, "v"), err, strings.TrimPrefix(version, "v")))
	} else if ok {
		log.Printf("update: installed %s at launch, relaunching %s", stagedTag, exe)
		if err := platform.Relaunch(exe, relaunchArgs(os.Args[1:]), lock); err != nil {
			log.Printf("update: relaunch %s: %v", exe, err)
			hub.setLaunchUpdateFailure(installedButNotStarted{stagedTag, err}.Error())
		}
	}
	hub.updater = &u
	hub.restart = func() error {
		hub.stageMu.Lock()
		tag := u.ReadyTag()
		if tag == "" {
			hub.stageMu.Unlock()
			return errors.New("no update is ready")
		}
		log.Printf("update: installing %s into %s", tag, root)
		ok, err := u.InstallStaged(root)
		hub.stageMu.Unlock()
		if err != nil {
			log.Printf("update: install %s: %v", tag, err)
			return err
		}
		if !ok {
			return errors.New("no update is ready")
		}
		if *flushWindow != nil {
			(*flushWindow)()
		}
		hub.StopAll()
		log.Printf("update: installed %s, relaunching %s", tag, exe)
		if err := platform.Relaunch(exe, relaunchArgs(os.Args[1:]), lock); err != nil {
			log.Printf("update: relaunch %s: %v", exe, err)
			return installedButNotStarted{tag, err}
		}
		return nil
	}
	go hub.watchUpdates(u)
}
