//go:build !darwin && !windows

package platform

import "errors"

const HasFileDialog = false

func ChooseFile(string) (string, error) { return "", errors.New("no system file dialog") }

func ChooseSaveFile(string, string) (string, error) {
	return "", errors.New("no system file dialog")
}

func ChooseFolder(string) (string, error) { return "", errors.New("no system file dialog") }
