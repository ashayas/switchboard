package platform

import (
	"fmt"
	"os"

	"golang.org/x/sys/windows/registry"
)

func ListenForURLs(scheme string) error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	set := func(path string, values map[string]string) error {
		k, _, err := registry.CreateKey(registry.CURRENT_USER, `Software\Classes\`+path, registry.SET_VALUE)
		if err != nil {
			return err
		}
		defer k.Close()
		for name, v := range values {
			if err := k.SetStringValue(name, v); err != nil {
				return err
			}
		}
		return nil
	}
	if err := set(scheme, map[string]string{"": "URL:Switchboard", "URL Protocol": ""}); err != nil {
		return err
	}
	return set(scheme+`\shell\open\command`, map[string]string{"": fmt.Sprintf(`"%s" "%%1"`, exe)})
}
