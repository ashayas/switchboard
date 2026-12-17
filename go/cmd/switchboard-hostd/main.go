package main

import (
	"fmt"
	"os"

	"switchboard/hostd"
)

func main() {
	if len(os.Args) < 2 {
		fmt.Fprintln(os.Stderr, "usage: switchboard-hostd version | connect DIR | daemon DIR")
		os.Exit(2)
	}
	var err error
	switch os.Args[1] {
	case "version":
		fmt.Println(hostd.SelfBuild())
		return
	case "connect", "daemon":
		if len(os.Args) < 3 {
			fmt.Fprintln(os.Stderr, "usage: switchboard-hostd", os.Args[1], "DIR")
			os.Exit(2)
		}
		exe, _ := os.Executable()
		if os.Args[1] == "connect" {
			err = hostd.Connect(os.Args[2], exe)
		} else {
			err = hostd.Daemon(os.Args[2], hostd.SelfBuild())
		}
	default:
		err = fmt.Errorf("unknown command %q", os.Args[1])
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "switchboard-hostd:", err)
		os.Exit(1)
	}
}
