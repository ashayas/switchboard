package platform

import (
	"errors"
	"fmt"
	"log"
	"os"
	"strconv"
	"strings"
	"time"
)

var exitProcess = os.Exit

const (
	newCopyStartWait = time.Minute
	startedFileEnv   = "SWITCHBOARD_STARTED_FILE"
)

var startedFile = takeStartedFile()

func takeStartedFile() string {
	path := os.Getenv(startedFileEnv)
	os.Unsetenv(startedFileEnv)
	return path
}

func ReportStarted() {
	if startedFile == "" {
		return
	}
	if err := os.WriteFile(startedFile, []byte(strconv.Itoa(os.Getpid())), 0o600); err != nil {
		log.Printf("tell the copy that relaunched this one it started: %v", err)
	}
	startedFile = ""
}

func Relaunch(exe string, args []string, lock *os.File) error {
	started, err := os.CreateTemp("", "switchboard-started-*")
	if err != nil {
		return err
	}
	started.Close()
	defer os.Remove(started.Name())
	if lock != nil {
		lock.Close()
	}
	cmd, err := startNewCopy(exe, args, append(os.Environ(), startedFileEnv+"="+started.Name()))
	if err != nil {
		return err
	}
	quit := make(chan error, 1)
	go func() { quit <- cmd.Wait() }()
	gaveUp := time.After(newCopyStartWait)
	poll := time.NewTicker(50 * time.Millisecond)
	defer poll.Stop()
	for {
		select {
		case err := <-quit:
			if err == nil {
				return errors.New("the new copy quit as it started")
			}
			return fmt.Errorf("the new copy quit as it started (%w)", err)
		case <-gaveUp:
			log.Printf("relaunch: %s has not said it started after %s; leaving it running", exe, newCopyStartWait)
			exitProcess(0)
			return nil
		case <-poll.C:
			if fileNamesPid(started.Name(), cmd.Process.Pid) {
				exitProcess(0)
				return nil
			}
		}
	}
}

func fileNamesPid(path string, pid int) bool {
	b, err := os.ReadFile(path)
	if err != nil {
		return false
	}
	named, err := strconv.Atoi(strings.TrimSpace(string(b)))
	return err == nil && named == pid
}
