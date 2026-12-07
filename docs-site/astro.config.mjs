// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import starlightLinksValidator from 'starlight-links-validator';

export default defineConfig({
	site: 'https://arrgh106.github.io',
	base: '/Tivio',
	integrations: [
		starlight({
			title: 'Tivio',
			description:
				'Self-hosted backend for the Tivio apps – for your family, your friends, or anyone you share your media with.',
			logo: {
				light: './src/assets/tivio-logo-light.svg',
				dark: './src/assets/tivio-logo-dark.svg',
				replacesTitle: true,
				alt: 'Tivio',
			},
			favicon: '/favicon.svg',
			social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/Arrgh106/Tivio' }],
			editLink: {
				baseUrl: 'https://github.com/Arrgh106/Tivio/edit/main/docs-site/',
			},
			defaultLocale: 'root',
			locales: {
				root: { label: 'English', lang: 'en' },
				de: { label: 'Deutsch', lang: 'de' },
			},
			customCss: ['./src/styles/tivio.css'],
			plugins: [starlightLinksValidator()],
			sidebar: [
				{
					label: 'Getting started',
					translations: { de: 'Erste Schritte' },
					items: ['getting-started/what-is-tivio', 'getting-started/quick-start'],
				},
				{
					label: 'Install',
					translations: { de: 'Installation' },
					items: ['install/unraid', 'install/all-in-one', 'install/external-proxy'],
				},
				{
					label: 'Guides',
					translations: { de: 'Anleitungen' },
					items: [
						'guides/accounts-and-profiles',
						'guides/sources',
						'guides/requests',
						'guides/sharing',
						'guides/administration',
						'guides/home-network',
						'guides/connect-apps',
					],
				},
				{
					label: 'Operations',
					translations: { de: 'Betrieb' },
					items: [
						'operations/backup-restore',
						'operations/updating',
						'operations/troubleshooting',
					],
				},
				{
					label: 'Reference',
					translations: { de: 'Referenz' },
					items: ['reference/configuration', 'reference/architecture', 'reference/security', 'reference/app-contract-series', 'reference/app-contract-teil-c'],
				},
				{
					label: 'Legal',
					translations: { de: 'Rechtliches' },
					items: ['terms', 'privacy'],
				},
			],
		}),
	],
});
