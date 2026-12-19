# Builds the OCI images and the dependency between them: vesper-runner is
# built on agent-base (deploy/agent-base/Dockerfile), so a runner's turns get
# the same toolchain as a microVM's.
#
#   docker buildx bake -f deploy/docker/docker-bake.hcl vesper-runner
#
# Run it from the repository root. CI overrides tags, platforms, caches and
# outputs with `--set`.

group "default" {
  targets = ["vesper", "vesper-runner"]
}

target "agent-base" {
  context    = "deploy/agent-base"
  dockerfile = "Dockerfile"
  tags       = ["vesper/agent-base:latest"]
}

target "vesper" {
  context    = "."
  dockerfile = "deploy/docker/vesper.Dockerfile"
  tags       = ["vesper:latest"]
}

target "vesper-runner" {
  context    = "."
  dockerfile = "deploy/docker/vesper-runner.Dockerfile"
  contexts = {
    agent-base = "target:agent-base"
  }
  tags = ["vesper-runner:latest"]
}
