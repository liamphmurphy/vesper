package harness

import (
	"encoding/json"
	"fmt"
	"sort"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
)

// Skills reach an agent as files in the workspace. Claude Code loads
// .claude/skills/<name>/SKILL.md natively (the description decides when);
// Codex loads .agents/skills/<name>/SKILL.md natively; other harnesses
// get the same file under .vesper-run/skills/ plus an index
// in AGENTS.md telling them when to read it.
const (
	claudeSkillsDir = ".claude/skills"
	plainSkillsDir  = ".vesper-run/skills"
	// SkillsExcludeFile lists workspace paths the turn wrapper adds to
	// .git/info/exclude so skills are never committed.
	SkillsExcludeFile = ".vesper-run/skills-exclude.txt"
)

// RenderSkill is a SKILL.md: YAML frontmatter, then the body.
func RenderSkill(s agentdef.Skill) []byte {
	name, _ := json.Marshal(s.Name) // JSON strings are valid YAML
	desc, _ := json.Marshal(s.Description)
	return []byte(fmt.Sprintf("---\nname: %s\ndescription: %s\n---\n\n%s\n", name, desc, s.Body))
}

// SkillFiles returns the workspace files for a resolved definition's skills,
// in Claude Code's skill directory and excluded from git.
func SkillFiles(skills []agentdef.Skill) map[string][]byte {
	files := map[string][]byte{}
	if len(skills) == 0 {
		return files
	}
	var exclude []string
	for _, s := range skills {
		files[claudeSkillsDir+"/"+s.Name+"/SKILL.md"] = RenderSkill(s)
		exclude = append(exclude, "/"+claudeSkillsDir+"/"+s.Name+"/")
	}
	sort.Strings(exclude)
	files[SkillsExcludeFile] = []byte(strings.Join(exclude, "\n") + "\n")
	return files
}

// nativeSkills reports whether a harness lists the skills SkillFilesFor
// installs by itself (Claude Code .claude/skills, Codex 0.169 and agy 1.5.8
// .agents/skills). An index in AGENTS.md would point the others at
// .vesper-run/skills, which SkillFilesFor writes for none of these.
func nativeSkills(name string) bool {
	return agentdef.CapsOf(name).SkillsDir != ""
}

// skillsIndex is the AGENTS.md section for harnesses without native skills.
func skillsIndex(skills []agentdef.Skill) string {
	var b strings.Builder
	b.WriteString("## Skills\n\nThese are playbooks for specific situations. When a task matches a description, read the file and follow it before you start.\n\n")
	for _, s := range skills {
		fmt.Fprintf(&b, "- `%s/%s/SKILL.md`: %s\n", plainSkillsDir, s.Name, s.Description)
	}
	b.WriteString("\n")
	return b.String()
}

// SkillFilesFor installs native skills where the selected harness discovers them.
func SkillFilesFor(skills []agentdef.Skill, name string) map[string][]byte {
	files := SkillFiles(skills)
	dir := agentdef.CapsOf(name).SkillsDir
	if dir == "" || dir == claudeSkillsDir {
		return files
	}
	out := map[string][]byte{}
	for p, body := range files {
		if p == SkillsExcludeFile {
			body = []byte(strings.ReplaceAll(string(body), "/"+claudeSkillsDir+"/", "/"+dir+"/"))
		}
		out[strings.ReplaceAll(p, claudeSkillsDir, dir)] = body
	}
	return out
}

// SkillNameFromPath extracts the skill slug when a tool call reads a Vesper
// skill playbook across any harness skill directory (.claude/skills,
// .agents/skills, or .vesper-run/skills). Returns "" for non-skill paths.
func SkillNameFromPath(p string) string {
	norm := strings.ReplaceAll(strings.TrimSpace(p), "\\", "/")
	if norm == "" {
		return ""
	}
	// Strip surrounding quotes if pulled out of a shell command token.
	norm = strings.Trim(norm, `"'`+"`")
	for _, marker := range []string{
		"/" + claudeSkillsDir + "/",
		claudeSkillsDir + "/",
		"/.agents/skills/",
		".agents/skills/",
		"/" + plainSkillsDir + "/",
		plainSkillsDir + "/",
	} {
		idx := strings.Index(norm, marker)
		if idx < 0 {
			continue
		}
		// Ensure relative markers only match at the start of the path.
		if !strings.HasPrefix(marker, "/") && idx > 0 {
			continue
		}
		rest := norm[idx+len(marker):]
		slash := strings.IndexByte(rest, '/')
		if slash <= 0 {
			continue
		}
		name := rest[:slash]
		file := rest[slash+1:]
		if name == "." || name == ".." || strings.Contains(name, "/") {
			continue
		}
		if strings.EqualFold(file, "SKILL.md") {
			return name
		}
	}
	return ""
}

// MergeSkills merges multiple skill slices into a deduplicated slice where
// later sets override earlier skills of the same name, capped at agentdef.MaxSkills.
func MergeSkills(sets ...[]agentdef.Skill) []agentdef.Skill {
	byName := make(map[string]agentdef.Skill)
	var order []string
	for _, set := range sets {
		for _, sk := range set {
			if sk.Name == "" {
				continue
			}
			if _, ok := byName[sk.Name]; !ok {
				order = append(order, sk.Name)
			}
			byName[sk.Name] = sk
		}
	}
	if len(order) == 0 {
		return nil
	}
	out := make([]agentdef.Skill, 0, min(len(order), agentdef.MaxSkills))
	for _, name := range order {
		if len(out) >= agentdef.MaxSkills {
			break
		}
		out = append(out, byName[name])
	}
	return out
}
