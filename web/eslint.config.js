import js from '@eslint/js'
import globals from 'globals'
import reactHooks from 'eslint-plugin-react-hooks'
import reactRefresh from 'eslint-plugin-react-refresh'
import tseslint from 'typescript-eslint'
import { defineConfig, globalIgnores } from 'eslint/config'

export default defineConfig([
  globalIgnores(['dist']),
  {
    files: ['**/*.{ts,tsx}'],
    extends: [
      js.configs.recommended,
      tseslint.configs.recommended,
      reactHooks.configs.flat.recommended,
      reactRefresh.configs.vite,
    ],
    languageOptions: {
      globals: globals.browser,
    },
    rules: {
      'react-refresh/only-export-components': 'off',
      // Catch both a single skeleton and a mapped row of skeletons before
      // an empty state. Leave independent card and chart skeletons alone.
      'no-restricted-syntax': [
        'error',
        {
          selector: [
            'ConditionalExpression[alternate.consequent.openingElement.name.name=/^(Empty|ListState)$/]',
            'ConditionalExpression[alternate.test.left.property.name="length"][alternate.consequent.openingElement.name.name="p"]',
          ].map(branch =>
            branch + ' > .consequent JSXOpeningElement[name.name="Skeleton"]'
          ).join(', '),
          message: 'Use one ListState with loading={isPending} for loading and empty results. See web/README.md.',
        },
      ],
    },
  },
])
