import React from "react";
import IconButton from "@mui/material/IconButton";
import Tooltip from "@mui/material/Tooltip";
import InfoOutlinedIcon from "@mui/icons-material/InfoOutlined";

/**
 * The explanation of a setting, behind an icon instead of a paragraph under the control. Opens on
 * hover, keyboard focus and tap.
 */
const InfoTip: React.FC<{ about: string; text: React.ReactNode }> = ({
  about,
  text,
}) => (
  <Tooltip
    title={text}
    describeChild
    arrow
    enterTouchDelay={0}
    leaveTouchDelay={8000}
  >
    <IconButton
      size="small"
      aria-label={`About ${about}`}
      sx={{ p: 0.5, color: "text.secondary" }}
    >
      <InfoOutlinedIcon sx={{ fontSize: 16 }} />
    </IconButton>
  </Tooltip>
);

export default InfoTip;
