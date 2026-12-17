package host

import "regexp"

var secrets = regexp.MustCompile(`sk-ant-[A-Za-z0-9_-]+|(?i)bearer\s+[A-Za-z0-9._~+/=-]+|/mcp/[A-Za-z0-9]+`)

func Redact(s string) string { return secrets.ReplaceAllString(s, "[hidden]") }
