export type Lang = 'en' | 'ar';

/** Repository and author links. The site origin lives only in astro.config.mjs. */
export const repoUrl = 'https://github.com/Ali-Jemo/ziqa-kernal';
export const githubUser = 'https://github.com/Ali-Jemo';
export const xUrl = 'https://x.com/AliJem0';
export const cloneCommand = 'git clone https://github.com/Ali-Jemo/ziqa-kernal.git';

export const author = {
  name: 'Ali Jemo',
  handle: 'JEMO',
  github: 'Ali-Jemo',
  x: '@AliJem0',
  copyright: 'Ali Hussein Hadi Obais',
};

type RailLink = { href: string; label: string };

const docsEn: RailLink[] = [
  { href: '/docs', label: 'Overview' },
  { href: '/docs/getting-started', label: 'Getting started' },
  { href: '/docs/toolchain', label: 'Toolchain' },
  { href: '/docs/building', label: 'Building' },
  { href: '/docs/qemu', label: 'Running in QEMU' },
  { href: '/docs/structure', label: 'Project structure' },
  { href: '/docs/modules', label: 'Module reference' },
  { href: '/docs/testing', label: 'Testing' },
  { href: '/docs/contributing', label: 'Contributing' },
  { href: '/docs/faq', label: 'FAQ' },
];

const docsAr: RailLink[] = [
  { href: '/ar/docs', label: 'نظرة عامة' },
  { href: '/ar/docs/getting-started', label: 'البداية' },
  { href: '/docs/toolchain', label: 'سلسلة الأدوات (EN)' },
  { href: '/docs/building', label: 'البناء (EN)' },
  { href: '/docs/qemu', label: 'QEMU (EN)' },
  { href: '/docs/structure', label: 'هيكل المشروع (EN)' },
  { href: '/docs/modules', label: 'مرجع الوحدات (EN)' },
  { href: '/docs/testing', label: 'الاختبارات (EN)' },
  { href: '/docs/contributing', label: 'المساهمة (EN)' },
  { href: '/ar/faq', label: 'أسئلة شائعة' },
];

const archEn: RailLink[] = [
  { href: '/architecture', label: 'Overview' },
  { href: '/architecture/boot', label: 'Boot' },
  { href: '/architecture/memory', label: 'Memory' },
  { href: '/architecture/interrupts', label: 'Interrupts' },
  { href: '/architecture/scheduler', label: 'Scheduler' },
  { href: '/architecture/drivers', label: 'Drivers' },
  { href: '/architecture/abi', label: 'ABIs and syscalls' },
  { href: '/architecture/vfs', label: 'Filesystems' },
  { href: '/architecture/ipc', label: 'IPC and schemes' },
  { href: '/architecture/security', label: 'Capabilities' },
  { href: '/architecture/graphics', label: 'Graphics' },
];

const archAr: RailLink[] = [
  { href: '/ar/architecture', label: 'نظرة عامة' },
  { href: '/architecture/boot', label: 'الإقلاع (EN)' },
  { href: '/architecture/memory', label: 'الذاكرة (EN)' },
  { href: '/architecture/interrupts', label: 'المقاطعات (EN)' },
  { href: '/architecture/scheduler', label: 'المجدول (EN)' },
  { href: '/architecture/drivers', label: 'التعريفات (EN)' },
  { href: '/architecture/abi', label: 'واجهات ABI (EN)' },
  { href: '/architecture/vfs', label: 'أنظمة الملفات (EN)' },
  { href: '/architecture/ipc', label: 'IPC (EN)' },
  { href: '/architecture/security', label: 'الصلاحيات (EN)' },
  { href: '/architecture/graphics', label: 'الرسوم (EN)' },
];

export function rail(section: 'docs' | 'architecture', lang: Lang): RailLink[] {
  if (section === 'docs') return lang === 'ar' ? docsAr : docsEn;
  return lang === 'ar' ? archAr : archEn;
}

export function navItems(lang: Lang): RailLink[] {
  if (lang === 'ar') {
    return [
      { href: '/ar/features', label: 'الميزات' },
      { href: '/ar/architecture', label: 'البنية' },
      { href: '/ar/docs', label: 'التوثيق' },
      { href: '/ar/roadmap', label: 'خارطة الطريق' },
      { href: '/ar/about', label: 'عن المشروع' },
    ];
  }
  return [
    { href: '/features', label: 'Features' },
    { href: '/architecture', label: 'Architecture' },
    { href: '/docs', label: 'Docs' },
    { href: '/roadmap', label: 'Roadmap' },
    { href: '/about', label: 'About' },
  ];
}

/** Pathname alternates. Absolute URLs are built from Astro.site in the layout. */
const pairs: Array<[string, string]> = [
  ['/', '/ar'],
  ['/features', '/ar/features'],
  ['/architecture', '/ar/architecture'],
  ['/docs', '/ar/docs'],
  ['/docs/getting-started', '/ar/docs/getting-started'],
  ['/docs/faq', '/ar/faq'],
  ['/roadmap', '/ar/roadmap'],
  ['/about', '/ar/about'],
];

function normalize(pathname: string): string {
  if (!pathname || pathname === '') return '/';
  const trimmed = pathname.length > 1 && pathname.endsWith('/') ? pathname.slice(0, -1) : pathname;
  return trimmed || '/';
}

export function alternates(pathname: string): { en: string; ar: string } {
  const path = normalize(pathname);
  for (const [en, ar] of pairs) {
    if (path === en) return { en, ar };
    if (path === ar) return { en, ar };
  }
  if (path.startsWith('/ar')) return { en: '/', ar: path };
  if (path.startsWith('/architecture')) return { en: path, ar: '/ar/architecture' };
  if (path.startsWith('/docs')) return { en: path, ar: '/ar/docs' };
  return { en: path, ar: '/ar' };
}

export function homeHref(lang: Lang): string {
  return lang === 'ar' ? '/ar' : '/';
}
