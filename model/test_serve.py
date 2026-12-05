"""Exercise startup contracts without loading model weights or using a GPU."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class ServingContract(unittest.TestCase):
    def run_profile(self, vision='1', spec='off', projector=True, lora=None, extra=None):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for name in ['model.gguf', 'draft.gguf', 'template.jinja', 'adapter.gguf']:
                (root / name).touch()
            if projector:
                (root / 'projector.gguf').touch()
            binary = root / 'llama-server'
            binary.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
            binary.chmod(0o755)
            env = dict(os.environ, LLAMA_SERVER=str(binary), MAIN_GGUF=str(root / 'model.gguf'),
                       MMPROJ=str(root / 'projector.gguf'), DRAFT_GGUF=str(root / 'draft.gguf'),
                       CHAT_TEMPLATE_FILE=str(root / 'template.jinja'), VISION=vision, SPEC=spec)
            if lora is not None:
                env['LORA_GGUF'] = str(root / lora)
            env.update({k: v.replace('__ROOT__', str(root)) for k, v in (extra or {}).items()})
            r = subprocess.run(['bash', str(Path(__file__).with_name('serve-qwen38.sh'))],
                               env=env, text=True, capture_output=True)
            # Temp paths differ per run: normalise so argv can be compared exactly.
            r.stdout = r.stdout.replace(str(root), '<root>')
            return r

    def argv(self, r):
        """The flags handed to llama-server (the lines after the two banner lines)."""
        return r.stdout.splitlines()[2:]

    def test_default_profile_argv_is_unchanged_by_the_adapter_knobs(self):
        """The deployed default (Hemmingway) must launch exactly as before LORA_GGUF/THINKING existed."""
        r = self.run_profile(spec='mtp', extra={
            'ALIAS': 'hemmingway-1.5-q8_0', 'CTX_SIZE': '262144', 'DRAFT_N_MAX': '3',
            'REASONING_FORMAT': 'deepseek'})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.argv(r), [
            '-m', '<root>/model.gguf', '--host', '0.0.0.0', '--port', '8085',
            '-a', 'hemmingway-1.5-q8_0', '-ngl', '99', '-sm', 'layer', '-mg', '0',
            '-c', '262144', '-ctk', 'q8_0', '-ctv', 'q8_0', '-fa', 'on',
            '--parallel', '1', '--cont-batching', '--jinja', '--metrics', '--slots',
            '--temp', '1.0', '--top-p', '0.95', '--top-k', '20', '--min-p', '0.0',
            '--reasoning-budget', '-1',
            '--chat-template-kwargs', '{"reasoning_effort":"medium"}',
            '--reasoning-format', 'deepseek',
            '--chat-template-file', '<root>/template.jinja',
            '-kvu', '--reasoning-preserve',
            '--spec-type', 'draft-mtp', '--spec-draft-n-max', '3',
            '--mmproj', '<root>/projector.gguf'])

    def test_adapter_is_loaded_with_thinking_off_as_one_kwargs_flag(self):
        r = self.run_profile(vision='0', spec='mtp', projector=False, lora='adapter.gguf',
                             extra={'THINKING': '0', 'REASONING_PRESERVE': '0'})
        self.assertEqual(r.returncode, 0, r.stderr)
        args = self.argv(r)
        self.assertEqual(args[args.index('--lora') + 1], '<root>/adapter.gguf')
        self.assertEqual(args.count('--chat-template-kwargs'), 1)
        self.assertEqual(args[args.index('--chat-template-kwargs') + 1], '{"enable_thinking":false}')
        self.assertNotIn('--reasoning-preserve', args)
        self.assertNotIn('--mmproj', args)

    def test_missing_adapter_fails_before_startup(self):
        r = self.run_profile(lora='absent.gguf')
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('LoRA adapter not found', r.stderr)

    def test_thinking_must_be_a_flag(self):
        r = self.run_profile(extra={'THINKING': 'off'})
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('THINKING must be 0 or 1', r.stderr)

    def test_vision_loads_projector_and_template_without_draft(self):
        r = self.run_profile()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('--mmproj\n', r.stdout)
        self.assertIn('--chat-template-file\n', r.stdout)
        self.assertNotIn('--spec-type\n', r.stdout)

    def test_missing_projector_cannot_silently_disable_vision(self):
        r = self.run_profile(projector=False)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('vision requested but projector not found', r.stderr)

    def test_incompatible_speculation_fails_before_startup(self):
        r = self.run_profile(spec='dflash')
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('SPEC=dflash with VISION=1', r.stderr)

    def test_sidecar_mtp_head_and_tensor_overrides(self):
        """Qwen4: MTP head as a -md sidecar, n-gram table kept in system RAM, extra shard."""
        r = self.run_profile(spec='mtp', extra={
            'MTP_GGUF': '__ROOT__/draft.gguf', 'OVERRIDE_TENSOR': 'per_layer_token_embd=CPU',
            'PLE_GGUF': '__ROOT__/model.gguf', 'REASONING_EFFORT': 'default'})
        self.assertEqual(r.returncode, 0, r.stderr)
        args = self.argv(r)
        self.assertEqual(args[args.index('-md') + 1], '<root>/draft.gguf')
        self.assertEqual(args[args.index('-ot') + 1], 'per_layer_token_embd=CPU')
        self.assertEqual(args[args.index('--ple') + 1], '<root>/model.gguf')
        self.assertIn('draft-mtp', args)
        self.assertNotIn('--chat-template-kwargs', args)

    def test_missing_mtp_head_fails_before_startup(self):
        r = self.run_profile(spec='mtp', extra={'MTP_GGUF': '/nonexistent/mtp.gguf'})
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('MTP head GGUF not found', r.stderr)

    def test_extra_args_are_appended_last_and_word_split(self):
        r = self.run_profile(extra={'EXTRA_ARGS': '-ts 1,1.2  -ub 1024'})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.argv(r)[-4:], ['-ts', '1,1.2', '-ub', '1024'])

    def test_text_profile_still_supports_dflash(self):
        r = self.run_profile(vision='0', spec='dflash', projector=False)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('draft-dflash\n', r.stdout)
        self.assertNotIn('--mmproj\n', r.stdout)


if __name__ == '__main__':
    unittest.main()
