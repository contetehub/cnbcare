import type { SVGProps } from "react";

type IconProps = SVGProps<SVGSVGElement> & { size?: number };

function base({ size = 18, ...props }: IconProps) {
  return {
    width: size,
    height: size,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.7,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    "aria-hidden": true,
    ...props,
  };
}

export const IconPuzzle = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M9.5 4.5a2 2 0 0 1 4 0V6H18a1 1 0 0 1 1 1v4.5h-1.5a2 2 0 0 0 0 4H19V19a1 1 0 0 1-1 1h-4.5v-1.5a2 2 0 0 0-4 0V20H5a1 1 0 0 1-1-1v-4.5h1.5a2 2 0 0 0 0-4H4V7a1 1 0 0 1 1-1h4.5Z" />
  </svg>
);

export const IconOverview = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 13.5a8 8 0 1 1 16 0" />
    <path d="m12 13.5 3.5-4" />
    <path d="M4.5 18.5h15" />
  </svg>
);

export const IconChat = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M5 5.5h14a1 1 0 0 1 1 1V15a1 1 0 0 1-1 1h-7.5L7 19.5V16H5a1 1 0 0 1-1-1V6.5a1 1 0 0 1 1-1Z" />
    <path d="M8 9.5h8M8 12.5h5" />
  </svg>
);

export const IconTrace = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 7h9M4 12h13M4 17h7" />
    <circle cx="17" cy="7" r="1.6" />
    <circle cx="20" cy="12" r="0.6" />
    <circle cx="15" cy="17" r="1.6" />
  </svg>
);

export const IconCase = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 8.5a1 1 0 0 1 1-1h4l1.5 2H19a1 1 0 0 1 1 1V18a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1Z" />
    <path d="M4 7V6a1 1 0 0 1 1-1h3.5" />
  </svg>
);

export const IconToken = (p: IconProps) => (
  <svg {...base(p)}>
    <circle cx="12" cy="12" r="8" />
    <circle cx="12" cy="12" r="4.5" />
    <path d="M12 9.5v5M10.2 12h3.6" />
  </svg>
);

export const IconConnectors = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M9 4v4M15 4v4" />
    <path d="M6.5 8h11v3a5.5 5.5 0 0 1-11 0Z" />
    <path d="M12 16.5V20" />
  </svg>
);

export const IconConversations = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 5.5h10a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1H8.5L5 15.5V13H4a1 1 0 0 1-1-1V6.5a1 1 0 0 1 1-1Z" />
    <path d="M18 9.5h2a1 1 0 0 1 1 1V16a1 1 0 0 1-1 1h-1v2.5L15.5 17H11a1 1 0 0 1-1-1v-1" />
  </svg>
);

export const IconSkills = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="m13 3.5-7 10h5l-1 7 8-11h-5.5Z" />
  </svg>
);

export const IconKnowledge = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M5 5.5A1.5 1.5 0 0 1 6.5 4H19v13H6.5A1.5 1.5 0 0 0 5 18.5Z" />
    <path d="M5 18.5A1.5 1.5 0 0 0 6.5 20H19v-3" />
    <path d="M9 8h6" />
  </svg>
);

export const IconQuickConnect = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M10 14a3.5 3.5 0 0 0 5 0l3-3a3.5 3.5 0 0 0-5-5l-.8.8" />
    <path d="M14 10a3.5 3.5 0 0 0-5 0l-3 3a3.5 3.5 0 0 0 5 5l.8-.8" />
  </svg>
);

export const IconModel = (p: IconProps) => (
  <svg {...base(p)}>
    <rect x="6.5" y="6.5" width="11" height="11" rx="1.6" />
    <rect x="9.5" y="9.5" width="5" height="5" rx="0.8" />
    <path d="M10 3.5v3M14 3.5v3M10 17.5v3M14 17.5v3M3.5 10h3M3.5 14h3M17.5 10h3M17.5 14h3" />
  </svg>
);

export const IconSettings = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 7h9M17 7h3M4 17h3M11 17h9" />
    <circle cx="15" cy="7" r="2" />
    <circle cx="9" cy="17" r="2" />
  </svg>
);

export const IconTools = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M15.5 4.5a4 4 0 0 0-3.4 5.4L5 17a2.1 2.1 0 0 0 3 3l7.1-7.1a4 4 0 0 0 5.4-3.4l-2.6 2.6-2.4-.6-.6-2.4Z" />
  </svg>
);

export const IconSendLog = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="m4 11.5 15-6.5-4.5 15-3-6Z" />
    <path d="m11.5 14 7.5-9" />
    <path d="M4 19h4" />
  </svg>
);
