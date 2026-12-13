import type { Project } from "../../types/project";
import {
  clearGeneratedMotionShaders,
  registerMotionShader,
} from "./registry";

// Fork hardening: project-file GLSL is only shape-checked by the serializer
// (any non-empty string). Re-apply the motion-shader contract here before
// registration so malformed/hostile shader source from an untrusted project
// is rejected instead of being handed to the GPU compiler on open. This
// mirrors checkContract in motion-shader-validator.ts without importing the
// WebGL validation renderer (avoids a cycle through motion-shader-renderer).
function passesShaderContract(
  def: NonNullable<Project["generatedShaders"]>[number],
): boolean {
  const glsl = def.glsl;
  if (typeof glsl !== "string" || glsl.trim().length === 0) return false;
  if (!glsl.includes("#version 300 es")) return false;
  if (!/out\s+vec4\s+fragColor\b/.test(glsl)) return false;
  const declaresInput = /uniform\s+sampler2D\s+u_input\b/.test(glsl);
  const referencesInput = /\bu_input\b/.test(glsl);
  if (def.category !== "fill" && !declaresInput) return false;
  if (def.category === "text" && !/uniform\s+float\s+u_progress\b/.test(glsl)) return false;
  if (def.category === "fill" && referencesInput) return false;
  return true;
}

export function registerProjectGeneratedShaders(
  project: Pick<Project, "generatedShaders">,
): void {
  clearGeneratedMotionShaders();
  const shaders = project.generatedShaders ?? [];
  for (const def of shaders) {
    try {
      if (!passesShaderContract(def)) continue;
      registerMotionShader(def);
    } catch {
      continue;
    }
  }
}
