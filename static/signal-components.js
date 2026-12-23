// GENERATED from design-system/signal-components.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// GENERATED from design-system/signal-components.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function installPapyrusSignal(root) {
  "use strict";

  const SVG_NS = "http://www.w3.org/2000/svg";
  const ICON_PATHS = Object.freeze({
    // Google Material Symbols Outlined, 24px/400; issue #1147 back navigation.
    arrow_back: "M313-440l224 224-57 56-320-320 320-320 57 56-224 224h487v80H313Z",
    // Google Material Symbols Outlined, 24px/400; issue #378 Clear entered values.
    ink_eraser: "M690-240h190v80H610l80-80Zm-500 80-85-85q-23-23-23.5-57t22.5-58l440-456q23-24 56.5-24t56.5 23l199 199q23 23 23 57t-23 57L520-160H190Zm296-80 314-322-198-198-442 456 64 64h262Zm-6-240Z",
    // Google Material Symbols Outlined, 24px/400; archive lifecycle controls.
    archive: "m480-240 160-160-56-56-64 64v-168h-80v168l-64-64-56 56 160 160ZM200-640v440h560v-440H200Zm0 520q-33 0-56.5-23.5T120-200v-499q0-14 4.5-27t13.5-24l50-61q11-14 27.5-21.5T250-840h460q18 0 34.5 7.5T772-811l50 61q9 11 13.5 24t4.5 27v499q0 33-23.5 56.5T760-120H200Zm16-600h528l-34-40H250l-34 40Zm264 300Z",
    unarchive: "M480-560 320-400l56 56 64-64v168h80v-168l64 64 56-56-160-160Zm-280-80v440h560v-440H200Zm0 520q-33 0-56.5-23.5T120-200v-499q0-14 4.5-27t13.5-24l50-61q11-14 27.5-21.5T250-840h460q18 0 34.5 7.5T772-811l50 61q9 11 13.5 24t4.5 27v499q0 33-23.5 56.5T760-120H200Zm16-600h528l-34-40H250l-34 40Zm264 300Z",
    warning: "m40-120 440-760 440 760H40Zm138-80h604L480-720 178-200Zm302-40q17 0 28.5-11.5T520-280q0-17-11.5-28.5T480-320q-17 0-28.5 11.5T440-280q0 17 11.5 28.5T480-240Zm-40-120h80v-200h-80v200Zm40-100Z",
    // Google Material Symbols Outlined, 24px/400; issue #1702 delivery-plan step states.
    radio_button_unchecked: "M480-80q-83 0-156-31.5T197-197q-54-54-85.5-127T80-480q0-83 31.5-156T197-763q54-54 127-85.5T480-880q83 0 156 31.5T763-763q54 54 85.5 127T880-480q0 83-31.5 156T763-197q-54 54-127 85.5T480-80Zm0-80q134 0 227-93t93-227q0-134-93-227t-227-93q-134 0-227 93t-93 227q0 134 93 227t227 93Zm0-320Z",
    progress_activity: "M480-80q-82 0-155-31.5t-127.5-86Q143-252 111.5-325T80-480q0-83 31.5-155.5t86-127Q252-817 325-848.5T480-880q17 0 28.5 11.5T520-840q0 17-11.5 28.5T480-800q-133 0-226.5 93.5T160-480q0 133 93.5 226.5T480-160q133 0 226.5-93.5T800-480q0-17 11.5-28.5T840-520q17 0 28.5 11.5T880-480q0 82-31.5 155t-86 127.5q-54.5 54.5-127 86T480-80Z",
    check_circle: "m424-296 282-282-56-56-226 226-114-114-56 56 170 170Zm56 216q-83 0-156-31.5T197-197q-54-54-85.5-127T80-480q0-83 31.5-156T197-763q54-54 127-85.5T480-880q83 0 156 31.5T763-763q54 54 85.5 127T880-480q0 83-31.5 156T763-197q-54 54-127 85.5T480-80Zm0-80q134 0 227-93t93-227q0-134-93-227t-227-93q-134 0-227 93t-93 227q0 134 93 227t227 93Zm0-320Z",
    error: "M480-280q17 0 28.5-11.5T520-320q0-17-11.5-28.5T480-360q-17 0-28.5 11.5T440-320q0 17 11.5 28.5T480-280Zm-40-160h80v-240h-80v240Zm40 360q-83 0-156-31.5T197-197q-54-54-85.5-127T80-480q0-83 31.5-156T197-763q54-54 127-85.5T480-880q83 0 156 31.5T763-763q54 54 85.5 127T880-480q0 83-31.5 156T763-197q-54 54-127 85.5T480-80Zm0-80q134 0 227-93t93-227q0-134-93-227t-227-93q-134 0-227 93t-93 227q0 134 93 227t227 93Zm0-320Z",
    skip_next: "M660-240v-480h80v480h-80Zm-440 0v-480l360 240-360 240Zm80-240Zm0 90 136-90-136-90v180Z",
    center_focus_strong: "M200-120q-33 0-56.5-23.5T120-200v-160h80v160h160v80H200Zm400 0v-80h160v-160h80v160q0 33-23.5 56.5T760-120H600ZM120-600v-160q0-33 23.5-56.5T200-840h160v80H200v160h-80Zm640 0v-160H600v-80h160q33 0 56.5 23.5T840-760v160h-80ZM480-280q-83 0-141.5-58.5T280-480q0-83 58.5-141.5T480-680q83 0 141.5 58.5T680-480q0 83-58.5 141.5T480-280Zm0-80q50 0 85-35t35-85q0-50-35-85t-85-35q-50 0-85 35t-35 85q0 50 35 85t85 35Zm0-120Z",
    info: "M440-280h80v-240h-80v240Zm40-320q17 0 28.5-11.5T520-640q0-17-11.5-28.5T480-680q-17 0-28.5 11.5T440-640q0 17 11.5 28.5T480-600Zm0 520q-83 0-156-31.5T197-197q-54-54-85.5-127T80-480q0-83 31.5-156T197-763q54-54 127-85.5T480-880q83 0 156 31.5T763-763q54 54 85.5 127T880-480q0 83-31.5 156T763-197q-54 54-127 85.5T480-80Zm0-80q134 0 227-93t93-227q0-134-93-227t-227-93q-134 0-227 93t-93 227q0 134 93 227t227 93Zm0-320Z",
    remove: "M200-440v-80h560v80H200Z",
    // Google Material Symbols Outlined, 24px/400; issue #1697 the Store workspace rail entry.
    storefront: "M841-518v318q0 33-23.5 56.5T761-120H201q-33 0-56.5-23.5T121-200v-318q-23-21-35.5-54t-.5-72l42-136q8-26 28.5-43t47.5-17h556q27 0 47 16.5t29 43.5l42 136q12 39-.5 71T841-518Zm-272-42q27 0 41-18.5t11-41.5l-22-140h-78v148q0 21 14 36.5t34 15.5Zm-180 0q23 0 37.5-15.5T441-612v-148h-78l-22 140q-4 24 10.5 42t37.5 18Zm-178 0q18 0 31.5-13t16.5-33l22-154h-78l-40 134q-6 20 6.5 43t41.5 23Zm540 0q29 0 42-23t6-43l-42-134h-76l22 154q3 20 16.5 33t31.5 13ZM201-200h560v-282q-5 2-6.5 2H751q-27 0-47.5-9T663-518q-18 18-41 28t-49 10q-27 0-50.5-10T481-518q-17 18-39.5 28T393-480q-29 0-52.5-10T299-518q-21 21-41.5 29.5T211-480h-4.5q-2.5 0-5.5-2v282Zm560 0H201h560Z",
    hub: "M240-40q-50 0-85-35t-35-85q0-50 35-85t85-35q14 0 26 3t23 8l57-71q-28-31-39-70t-5-78l-81-27q-17 25-43 40t-58 15q-50 0-85-35T0-580q0-50 35-85t85-35q50 0 85 35t35 85v8l81 28q20-36 53.5-61t75.5-32v-87q-39-11-64.5-42.5T360-840q0-50 35-85t85-35q50 0 85 35t35 85q0 42-26 73.5T510-724v87q42 7 75.5 32t53.5 61l81-28v-8q0-50 35-85t85-35q50 0 85 35t35 85q0 50-35 85t-85 35q-32 0-58.5-15T739-515l-81 27q6 39-5 77.5T614-340l57 70q11-5 23-7.5t26-2.5q50 0 85 35t35 85q0 50-35 85t-85 35q-50 0-85-35t-35-85q0-20 6.5-38.5T624-232l-57-71q-41 23-87.5 23T392-303l-56 71q11 15 17.5 33.5T360-160q0 50-35 85t-85 35ZM120-540q17 0 28.5-11.5T160-580q0-17-11.5-28.5T120-620q-17 0-28.5 11.5T80-580q0 17 11.5 28.5T120-540Zm120 420q17 0 28.5-11.5T280-160q0-17-11.5-28.5T240-200q-17 0-28.5 11.5T200-160q0 17 11.5 28.5T240-120Zm240-680q17 0 28.5-11.5T520-840q0-17-11.5-28.5T480-880q-17 0-28.5 11.5T440-840q0 17 11.5 28.5T480-800Zm0 440q42 0 71-29t29-71q0-42-29-71t-71-29q-42 0-71 29t-29 71q0 42 29 71t71 29Zm240 240q17 0 28.5-11.5T760-160q0-17-11.5-28.5T720-200q-17 0-28.5 11.5T680-160q0 17 11.5 28.5T720-120Zm120-420q17 0 28.5-11.5T880-580q0-17-11.5-28.5T840-620q-17 0-28.5 11.5T800-580q0 17 11.5 28.5T840-540ZM480-840ZM120-580Zm360 120Zm360-120ZM240-160Zm480 0Z",
    format_bold: "M272-200v-560h221q65 0 120 40t55 111q0 51-23 78.5T602-491q25 11 55.5 41t30.5 90q0 89-65 124.5T501-200H272Zm121-112h104q48 0 58.5-24.5T566-372q0-11-10.5-35.5T494-432H393v120Zm0-228h93q33 0 48-17t15-38q0-24-17-39t-44-15h-95v109Z",
    format_strikethrough: "M80-400v-80h800v80H80Zm340-160v-120H200v-120h560v120H540v120H420Zm0 400v-160h120v160H420Z",
    add: "M440-440H200v-80h240v-240h80v240h240v80H520v240h-80v-240Z",
    arrow_drop_down: "M480-360 280-560h400L480-360Z",
    check: "M382-240 154-468l57-57 171 171 367-367 57 57-424 424Z",
    chevron_left: "M560-240 320-480l240-240 56 56-184 184 184 184-56 56Z",
    chevron_right: "M504-480 320-664l56-56 240 240-240 240-56-56 184-184Z",
    close: "m256-200-56-56 224-224-224-224 56-56 224 224 224-224 56 56-224 224 224 224-56 56-224-224-224 224Z",
    // Google Material Symbols Outlined, 24px/400; issue #1320 links and sections while inline editing.
    open_in_new: "M200-120q-33 0-56.5-23.5T120-200v-560q0-33 23.5-56.5T200-840h280v80H200v560h560v-280h80v280q0 33-23.5 56.5T760-120H200Zm188-212-56-56 372-372H560v-80h280v280h-80v-144L388-332Z",
    unfold_more: "M480-120 300-300l58-58 122 122 122-122 58 58-180 180ZM358-598l-58-58 180-180 180 180-58 58-122-122-122 122Z",
    unfold_less: "m356-160-56-56 180-180 180 180-56 56-124-124-124 124Zm124-404L300-744l56-56 124 124 124-124 56 56-180 180Z",
    visibility_off: "m644-428-58-58q9-47-27-88t-93-32l-58-58q17-8 34.5-12t37.5-4q75 0 127.5 52.5T660-500q0 20-4 37.5T644-428Zm128 126-58-56q38-29 67.5-63.5T832-500q-50-101-143.5-160.5T480-720q-29 0-57 4t-55 12l-62-62q41-17 84-25.5t90-8.5q151 0 269 83.5T920-500q-23 59-60.5 109.5T772-302Zm20 246L624-222q-35 11-70.5 16.5T480-200q-151 0-269-83.5T40-500q21-53 53-98.5t73-81.5L56-792l56-56 736 736-56 56ZM222-624q-29 26-53 57t-41 67q50 101 143.5 160.5T480-280q20 0 39-2.5t39-5.5l-36-38q-11 3-21 4.5t-21 1.5q-75 0-127.5-52.5T300-500q0-11 1.5-21t4.5-21l-84-82Zm319 93Zm-151 75Z",
    comment: "M240-400h320v-80H240v80Zm0-120h480v-80H240v80Zm0-120h480v-80H240v80ZM80-80v-720q0-33 23.5-56.5T160-880h640q33 0 56.5 23.5T880-800v480q0 33-23.5 56.5T800-240H240L80-80Zm126-240h594v-480H160v525l46-45Zm-46 0v-480 480Z",
    description: "M320-240h320v-80H320v80Zm0-160h320v-80H320v80ZM240-80q-33 0-56.5-23.5T160-160v-640q0-33 23.5-56.5T240-880h320l240 240v480q0 33-23.5 56.5T720-80H240Zm280-520v-200H240v640h480v-440H520ZM240-800v200-200 640-640Z",
    draft: "M320-240h320v-80H320v80Zm0-160h320v-80H320v80ZM240-80q-33 0-56.5-23.5T160-160v-640q0-33 23.5-56.5T240-880h320l240 240v480q0 33-23.5 56.5T720-80H240Zm280-520h200L520-800v200Z",
    edit: "M200-200h57l391-391-57-57-391 391v57Zm-80 80v-170l528-527q12-11 26.5-17t30.5-6q16 0 31 6t26 18l55 56q12 11 17.5 26t5.5 30q0 16-5.5 30.5T817-647L290-120H120Zm640-584-56-56 56 56Zm-141 85-28-29 57 57-29-28Z",
    switch_account: "M645-555q35-35 35-85t-35-85q-35-35-85-35t-85 35q-35 35-35 85t35 85q35 35 85 35t85-35ZM320-330q45-53 108-81.5T560-440q69 0 132 28.5T800-330v-470H320v470Zm0 90q-33 0-56.5-23.5T240-320v-480q0-33 23.5-56.5T320-880h480q33 0 56.5 23.5T880-800v480q0 33-23.5 56.5T800-240H320ZM160-80q-33 0-56.5-23.5T80-160v-560h80v560h560v80H160Zm371.5-531.5Q520-623 520-640t11.5-28.5Q543-680 560-680t28.5 11.5Q600-657 600-640t-11.5 28.5Q577-600 560-600t-28.5-11.5ZM428-320h264q-29-20-63-30t-69-10q-35 0-69 10t-63 30Zm132-245Z",
    drive_file_move: "M200-160q-33 0-56.5-23.5T120-240v-480q0-33 23.5-56.5T200-800h240l80 80h240q33 0 56.5 23.5T840-640v200h-80v-200H487l-80-80H200v480h280v80H200Zm480 80-56-56 103-104H560v-80h167L624-424l56-56 200 200L680-80Z",
    drag_handle: "M120-280v-80h720v80H120Zm0-320v-80h720v80H120Z",
    folder: "M160-160q-33 0-56.5-23.5T80-240v-480q0-33 23.5-56.5T160-800h240l80 80h320q33 0 56.5 23.5T880-640v400q0 33-23.5 56.5T800-160H160Zm0-80h640v-400H447l-80-80H160v480Zm0 0v-480 480Z",
    chat: "M240-400h320v-80H240v80Zm0-120h480v-80H240v80Zm0-120h480v-80H240v80ZM80-80v-720q0-33 23.5-56.5T160-880h640q33 0 56.5 23.5T880-800v480q0 33-23.5 56.5T800-240H240L80-80Zm126-240h594v-480H160v525l46-45Zm-46 0v-480 480Z",
    content_copy: "M360-240q-33 0-56.5-23.5T280-320v-480q0-33 23.5-56.5T360-880h400q33 0 56.5 23.5T840-800v480q0 33-23.5 56.5T760-240H360Zm0-80h400v-480H360v480ZM200-80q-33 0-56.5-23.5T120-160v-520h80v520h440v80H200Zm160-240v-480 480Z",
    create_new_folder: "M120-160q-33 0-56.5-23.5T40-240v-480q0-33 23.5-56.5T120-800h280l80 80h360q33 0 56.5 23.5T920-640v400q0 33-23.5 56.5T840-160H120Zm0-80h720v-400H447l-80-80H120v480Zm320-80h80v-120h120v-80H520v-120h-80v120H320v80h120v120ZM120-240v-480 480Z",
    delete: "M280-120q-33 0-56.5-23.5T200-200v-520h-40v-80h200v-40h240v40h200v80h-40v520q0 33-23.5 56.5T680-120H280Zm400-600H280v520h400v-520ZM360-280h80v-360h-80v360Zm160 0h80v-360h-80v360ZM280-720v520-520Z",
    note_add: "M440-240h80v-120h120v-80H520v-120h-80v120H320v80h120v120ZM240-80q-33 0-56.5-23.5T160-160v-640q0-33 23.5-56.5T240-880h320l240 240v480q0 33-23.5 56.5T720-80H240Zm280-520v-200H240v640h480v-440H520ZM240-800v200-200 640-640Z",
    dark_mode: "M480-120q-150 0-255-105T120-480q0-150 105-255t255-105q14 0 27.5 1t26.5 3q-41 29-65.5 75.5T444-660q0 90 63 153t153 63q55 0 101-24.5t75-65.5q2 13 3 26.5t1 27.5q0 150-105 255T480-120Zm0-80q88 0 158-48.5T740-375q-20 5-40 8t-40 3q-123 0-209.5-86.5T364-660q0-20 3-40t8-40q-78 32-126.5 102T200-480q0 116 82 198t198 82Zm-10-270Z",
    download: "M480-320 280-520l56-58 104 104v-326h80v326l104-104 56 58-200 200ZM240-160q-33 0-56.5-23.5T160-240v-120h80v120h480v-120h80v120q0 33-23.5 56.5T720-160H240Z",
    extension: "M320-200q-50 0-85-35t-35-85v-80H80v-80h120v-80q0-50 35-85t85-35h80v-120h80v120h80q50 0 85 35t35 85v80h120v80H680v80q0 50-35 85t-85 35h-80v120h-80v-120h-80Zm0-80h240q17 0 28.5-11.5T600-320v-240q0-17-11.5-28.5T560-600H320q-17 0-28.5 11.5T280-560v240q0 17 11.5 28.5T320-280Zm40-80h160v-160H360v160Zm80-80Z",
    groups: "M0-240v-63q0-43 44-70t116-27q13 0 25 .5t23 2.5q-14 21-21 44t-7 48v65H0Zm240 0v-65q0-32 17.5-58.5T307-410q32-20 76.5-30t96.5-10q53 0 97.5 10t76.5 30q32 20 49 46.5t17 58.5v65H240Zm540 0v-65q0-26-6.5-49T754-397q11-2 22.5-2.5t23.5-.5q72 0 116 26.5t44 70.5v63H780Zm-455-80h311q-10-20-55.5-35T480-370q-55 0-100.5 15T325-320ZM160-440q-33 0-56.5-23.5T80-520q0-34 23.5-57t56.5-23q34 0 57 23t23 57q0 33-23 56.5T160-440Zm640 0q-33 0-56.5-23.5T720-520q0-34 23.5-57t56.5-23q34 0 57 23t23 57q0 33-23 56.5T800-440Zm-320-40q-50 0-85-35t-35-85q0-51 35-85.5t85-34.5q51 0 85.5 34.5T600-600q0 50-34.5 85T480-480Zm0-80q17 0 28.5-11.5T520-600q0-17-11.5-28.5T480-640q-17 0-28.5 11.5T440-600q0 17 11.5 28.5T480-560Zm1 240Zm-1-280Z",
    inbox: "M200-120q-33 0-56.5-23.5T120-200v-560q0-33 23.5-56.5T200-840h560q33 0 56.5 23.5T840-760v560q0 33-23.5 56.5T760-120H200Zm0-80h560v-120H640q-30 38-71.5 59T480-240q-47 0-88.5-21T320-320H200v120Zm280-120q32 0 59-16.5t44-43.5q6-9 15-14.5t20-5.5h142v-360H200v360h142q11 0 20 5.5t15 14.5q17 27 44 43.5t59 16.5ZM200-200h560-560Z",
    keyboard_return: "m272-440 116 116q11 11 11 28t-11 28q-11 11-28 11t-28-11L148-452q-6-6-8.5-13t-2.5-15q0-8 2.5-15t8.5-13l184-184q11-11 28-11t28 11q11 11 11 28t-11 28L272-520h488v-120q0-17 11.5-28.5T800-680q17 0 28.5 11.5T840-640v120q0 33-23.5 56.5T760-440H272Z",
    stop: "M240-240v-480h480v480H240Z",
    key: "M223.5-423.5Q200-447 200-480t23.5-56.5Q247-560 280-560t56.5 23.5Q360-513 360-480t-23.5 56.5Q313-400 280-400t-56.5-23.5ZM280-240q-100 0-170-70T40-480q0-100 70-170t170-70q67 0 121.5 33t86.5 87h352l120 120-180 180-80-60-80 60-85-60h-47q-32 54-86.5 87T280-240Zm0-80q56 0 98.5-34t56.5-86h125l58 41 82-61 71 55 75-75-40-40H435q-14-52-56.5-86T280-640q-66 0-113 47t-47 113q0 66 47 113t113 47Z",
    // Issue #1484: Recipient view open and lock actions.
    lock: "M240-80q-33 0-56.5-23.5T160-160v-400q0-33 23.5-56.5T240-640h40v-80q0-83 58.5-141.5T480-920q83 0 141.5 58.5T680-720v80h40q33 0 56.5 23.5T800-560v400q0 33-23.5 56.5T720-80H240Zm0-80h480v-400H240v400Zm296.5-143.5Q560-327 560-360t-23.5-56.5Q513-440 480-440t-56.5 23.5Q400-393 400-360t23.5 56.5Q447-280 480-280t56.5-23.5ZM360-640h240v-80q0-50-35-85t-85-35q-50 0-85 35t-35 85v80ZM240-160v-400 400Z",
    lock_open_right: "M240-160h480v-400H240v400Zm296.5-143.5Q560-327 560-360t-23.5-56.5Q513-440 480-440t-56.5 23.5Q400-393 400-360t23.5 56.5Q447-280 480-280t56.5-23.5ZM240-160v-400 400Zm0 80q-33 0-56.5-23.5T160-160v-400q0-33 23.5-56.5T240-640h280v-80q0-83 58.5-141.5T720-920q83 0 141.5 58.5T920-720h-80q0-50-35-85t-85-35q-50 0-85 35t-35 85v80h120q33 0 56.5 23.5T800-560v400q0 33-23.5 56.5T720-80H240Z",
    mail: "M160-160q-33 0-56.5-23.5T80-240v-480q0-33 23.5-56.5T160-800h640q33 0 56.5 23.5T880-720v480q0 33-23.5 56.5T800-160H160Zm320-280L160-640v400h640v-400L480-440Zm0-80 320-200H160l320 200ZM160-640v-80 480-400Z",
    print: "M640-640v-120H320v120h-80v-200h480v200h-80Zm-480 80h640-640Zm560 100q17 0 28.5-11.5T760-500q0-17-11.5-28.5T720-540q-17 0-28.5 11.5T680-500q0 17 11.5 28.5T720-460Zm-80 260v-160H320v160h320Zm80 80H240v-160H80v-240q0-51 35-85.5t85-34.5h560q51 0 85.5 34.5T880-520v240H720v160Zm80-240v-160q0-17-11.5-28.5T760-560H200q-17 0-28.5 11.5T160-520v160h80v-80h480v80h80Z",
    redo: "M396-200q-97 0-166.5-63T160-420q0-94 69.5-157T396-640h252L544-744l56-56 200 200-200 200-56-56 104-104H396q-63 0-109.5 40T240-420q0 60 46.5 100T396-280h284v80H396Z",
    replay: "M480-80q-75 0-140.5-28.5t-114-77q-48.5-48.5-77-114T120-440h80q0 117 81.5 198.5T480-160q117 0 198.5-81.5T760-440q0-117-81.5-198.5T480-720h-6l62 62-56 58-160-160 160-160 56 58-62 62h6q75 0 140.5 28.5t114 77q48.5 48.5 77 114T840-440q0 75-28.5 140.5t-77 114q-48.5 48.5-114 77T480-80Z",
    share: "M680-80q-50 0-85-35t-35-85q0-6 3-28L282-392q-16 15-37 23.5t-45 8.5q-50 0-85-35t-35-85q0-50 35-85t85-35q24 0 45 8.5t37 23.5l281-164q-2-7-2.5-13.5T560-760q0-50 35-85t85-35q50 0 85 35t35 85q0 50-35 85t-85 35q-24 0-45-8.5T598-672L317-508q2 7 2.5 13.5t.5 14.5q0 8-.5 14.5T317-452l281 164q16-15 37-23.5t45-8.5q50 0 85 35t35 85q0 50-35 85t-85 35Zm0-80q17 0 28.5-11.5T720-200q0-17-11.5-28.5T680-240q-17 0-28.5 11.5T640-200q0 17 11.5 28.5T680-160ZM200-440q17 0 28.5-11.5T240-480q0-17-11.5-28.5T200-520q-17 0-28.5 11.5T160-480q0 17 11.5 28.5T200-440Zm508.5-291.5Q720-743 720-760t-11.5-28.5Q697-800 680-800t-28.5 11.5Q640-777 640-760t11.5 28.5Q663-720 680-720t28.5-11.5ZM680-200ZM200-480Zm480-280Z",
    // Google Material Symbols Outlined, 24px/400; issue #1191 Settings workspace.
    settings: "m370-80-16-128q-13-5-24.5-12T307-235l-119 50L78-375l103-78q-1-7-1-13.5v-27q0-6.5 1-13.5L78-585l110-190 119 50q11-8 23-15t24-12l16-128h220l16 128q13 5 24.5 12t22.5 15l119-50 110 190-103 78q1 7 1 13.5v27q0 6.5-2 13.5l103 78-110 190-118-50q-11 8-23 15t-24 12L590-80H370Zm70-80h79l14-106q31-8 57.5-23.5T639-327l99 41 39-68-86-65q5-14 7-29.5t2-31.5q0-16-2-31.5t-7-29.5l86-65-39-68-99 42q-22-23-48.5-38.5T533-694l-13-106h-79l-14 106q-31 8-57.5 23.5T321-633l-99-41-39 68 86 64q-5 15-7 30t-2 32q0 16 2 31t7 30l-86 65 39 68 99-42q22 23 48.5 38.5T427-266l13 106Zm42-180q58 0 99-41t41-99q0-58-41-99t-99-41q-59 0-99.5 41T342-480q0 58 40.5 99t99.5 41Zm-2-140Z",
    // Google Material Symbols Outlined, 24px/400; issue #1191 compact rail drawer.
    menu: "M120-240v-80h720v80H120Zm0-200v-80h720v80H120Zm0-200v-80h720v80H120Z",
    toggle_on: "M280-240q-100 0-170-70T40-480q0-100 70-170t170-70h400q100 0 170 70t70 170q0 100-70 170t-170 70H280Zm0-80h400q66 0 113-47t47-113q0-66-47-113t-113-47H280q-66 0-113 47t-47 113q0 66 47 113t113 47Zm485-75q35-35 35-85t-35-85q-35-35-85-35t-85 35q-35 35-35 85t35 85q35 35 85 35t85-35Zm-285-85Z",
    compare: "M400-40v-80H200q-33 0-56.5-23.5T120-200v-560q0-33 23.5-56.5T200-840h200v-80h80v880h-80ZM200-240h200v-240L200-240Zm360 120v-360l200 240v-520H560v-80h200q33 0 56.5 23.5T840-760v560q0 33-23.5 56.5T760-120H560Z",
    undo: "M280-200v-80h284q63 0 109.5-40T720-420q0-60-46.5-100T564-560H312l104 104-56 56-200-200 200-200 56 56-104 104h252q97 0 166.5 63T800-420q0 94-69.5 157T564-200H280Z",
    upload_file: "M440-320v-326L336-542l-56-58 200-200 200 200-56 58-104-104v326h-80ZM240-160q-33 0-56.5-23.5T160-240v-120h80v120h480v-120h80v120q0 33-23.5 56.5T720-160H240Z",
    hearing: "M680-80q-62 0-101.5-31T518-202q-17-50-32.5-70T414-336q-62-50-98-113t-36-151q0-119 80.5-199.5T560-880q119 0 199.5 80.5T840-600h-80q0-85-57.5-142.5T560-800q-85 0-142.5 57.5T360-600q0 68 27 116t77 86q52 38 81 74t43 78q14 44 33.5 65t58.5 21q33 0 56.5-23.5T760-240h80q0 66-47 113T680-80ZM248-290q-59-60-93.5-139.5T120-600q0-92 34.5-172T248-912l58 56q-50 50-78 115.5T200-600q0 74 28 139t78 115l-58 56Zm312-210q-42 0-71-29.5T460-600q0-42 29-71t71-29q42 0 71 29t29 71q0 41-29 70.5T560-500Z",
    pause: "M520-200v-560h240v560H520Zm-320 0v-560h240v560H200Zm400-80h80v-400h-80v400Zm-320 0h80v-400h-80v400Zm0-400v400-400Zm320 0v400-400Z",
    play_arrow: "M320-200v-560l440 280-440 280Zm80-280Zm0 134 210-134-210-134v268Z",
    mic: "M395-435q-35-35-35-85v-240q0-50 35-85t85-35q50 0 85 35t35 85v240q0 50-35 85t-85 35q-50 0-85-35Zm85-205Zm-40 520v-123q-104-14-172-93t-68-184h80q0 83 58.5 141.5T480-320q83 0 141.5-58.5T680-520h80q0 105-68 184t-172 93v123h-80Zm68.5-371.5Q520-503 520-520v-240q0-17-11.5-28.5T480-800q-17 0-28.5 11.5T440-760v240q0 17 11.5 28.5T480-480q17 0 28.5-11.5Z",
    more_horiz: "M240-400q-33 0-56.5-23.5T160-480q0-33 23.5-56.5T240-560q33 0 56.5 23.5T320-480q0 33-23.5 56.5T240-400Zm240 0q-33 0-56.5-23.5T400-480q0-33 23.5-56.5T480-560q33 0 56.5 23.5T560-480q0 33-23.5 56.5T480-400Zm240 0q-33 0-56.5-23.5T640-480q0-33 23.5-56.5T720-560q33 0 56.5 23.5T800-480q0 33-23.5 56.5T720-400Z",
    more_vert: "M480-160q-33 0-56.5-23.5T400-240q0-33 23.5-56.5T480-320q33 0 56.5 23.5T560-240q0 33-23.5 56.5T480-160Zm0-240q-33 0-56.5-23.5T400-480q0-33 23.5-56.5T480-560q33 0 56.5 23.5T560-480q0 33-23.5 56.5T480-400Zm0-240q-33 0-56.5-23.5T400-720q0-33 23.5-56.5T480-800q33 0 56.5 23.5T560-720q0 33-23.5 56.5T480-640Z",
    new_releases: "m344-60-76-128-144-32 14-148-98-112 98-112-14-148 144-32 76-128 136 58 136-58 76 128 144 32-14 148 98 112-98 112 14 148-144 32-76 128-136-58-136 58Zm34-102 102-44 104 44 56-96 110-26-10-112 74-84-74-86 10-112-110-24-58-96-102 44-104-44-56 96-110 24 10 112-74 86 74 84-10 114 110 24 58 96Zm102-318Zm-42 142 226-226-56-58-170 170-86-84-56 56 142 142Z",
    outbox: "M440-400v-166l-64 64-56-58 160-160 160 160-56 58-64-64v166h-80ZM200-120q-33 0-56.5-23.5T120-200v-560q0-33 23.5-56.5T200-840h560q33 0 56.5 23.5T840-760v560q0 33-23.5 56.5T760-120H200Zm0-80h560v-120H640q-30 38-71.5 59T480-240q-47 0-88.5-21T320-320H200v120Zm349-142q31-22 43-58h168v-360H200v360h168q12 36 43 58t69 22q38 0 69-22ZM200-200h560-560Z",
    palette: "M480-80q-82 0-155-31.5t-127.5-86Q143-252 111.5-325T80-480q0-83 32.5-156t88-127Q256-817 330-848.5T488-880q80 0 151 27.5t124.5 76q53.5 48.5 85 115T880-518q0 115-70 176.5T640-280h-74q-9 0-12.5 5t-3.5 11q0 12 15 34.5t15 51.5q0 50-27.5 74T480-80Zm0-400Zm-177 23q17-17 17-43t-17-43q-17-17-43-17t-43 17q-17 17-17 43t17 43q17 17 43 17t43-17Zm120-160q17-17 17-43t-17-43q-17-17-43-17t-43 17q-17 17-17 43t17 43q17 17 43 17t43-17Zm200 0q17-17 17-43t-17-43q-17-17-43-17t-43 17q-17 17-17 43t17 43q17 17 43 17t43-17Zm120 160q17-17 17-43t-17-43q-17-17-43-17t-43 17q-17 17-17 43t17 43q17 17 43 17t43-17ZM480-160q9 0 14.5-5t5.5-13q0-14-15-33t-15-57q0-42 29-67t71-25h70q66 0 113-38.5T800-518q0-121-92.5-201.5T488-800q-136 0-232 93t-96 227q0 133 93.5 226.5T480-160Z",
    // Google Material Symbols Outlined, 24px/400; issue #2357 in-document search toolbar.
    search: "M784-120 532-372q-30 24-69 38t-83 14q-109 0-184.5-75.5T120-580q0-109 75.5-184.5T380-840q109 0 184.5 75.5T640-580q0 44-14 83t-38 69l252 252-56 56ZM380-400q75 0 127.5-52.5T560-580q0-75-52.5-127.5T380-760q-75 0-127.5 52.5T200-580q0 75 52.5 127.5T380-400Z",
    keyboard_arrow_up: "M480-528 296-344l-56-56 240-240 240 240-56 56-184-184Z",
    keyboard_arrow_down: "M480-344 240-584l56-56 184 184 184-184 56 56-240 240Z",
    // Google Material Symbols Outlined, 24px/400; issue #2411 Direction A mobile chrome icons.
    arrow_upward: "M440-160v-487L216-423l-56-57 320-320 320 320-56 57-224-224v487h-80Z",
    chat_bubble: "M80-80v-720q0-33 23.5-56.5T160-880h640q33 0 56.5 23.5T880-800v480q0 33-23.5 56.5T800-240H240L80-80Zm126-240h594v-480H160v525l46-45Zm-46 0v-480 480Z",
    qr_code_scanner: "M80-680v-200h200v80H160v120H80Zm0 600v-200h80v120h120v80H80Zm600 0v-80h120v-120h80v200H680Zm120-600v-120H680v-80h200v200h-80ZM700-260h60v60h-60v-60Zm0-120h60v60h-60v-60Zm-60 60h60v60h-60v-60Zm-60 60h60v60h-60v-60Zm-60-60h60v60h-60v-60Zm120-120h60v60h-60v-60Zm-60 60h60v60h-60v-60Zm-60-60h60v60h-60v-60Zm240-320v240H520v-240h240ZM440-440v240H200v-240h240Zm0-320v240H200v-240h240Zm-60 500v-120H260v120h120Zm0-320v-120H260v120h120Zm320 0v-120H580v120h120Z",
  });
  const MATERIAL_ICON_SYMBOLS = Object.freeze(Object.keys(ICON_PATHS).sort());
  const BADGE_VARIANTS = new Set(["outline", "info", "live", "caution", "success", "error"]);
  const CARD_SURFACES = new Set(["panel", "raised", "info", "live", "caution", "success", "error"]);
  const BUTTON_VARIANTS = Object.freeze({
    secondary: null,
    primary: "btn--primary",
    quiet: "btn--ghost",
    "danger-secondary": "btn--danger-secondary",
    "danger-primary": "btn--danger-primary",
    caution: "btn--caution",
    success: "btn--success",
    // REQ-PAP-387 / DET-PAP-383 (issue #1486): a labelled action inside a
    // contextual toolbar, shaped like the toolbar's icon buttons.
    toolbar: "btn--toolbar",
  });
  const BUTTON_VARIANT_CLASSES = Object.freeze(Object.values(BUTTON_VARIANTS).filter(Boolean));
  const ICON_BUTTON_VARIANTS = Object.freeze({
    secondary: null,
    primary: "icon-btn--primary",
    quiet: "icon-btn--ghost",
    "danger-secondary": "btn--danger-secondary",
  });
  const ICON_BUTTON_BADGE_COLORS = Object.freeze(["info", "success", "caution", "error"]);
  const STATIC_CONTRACTS = Object.freeze([
    ["workspaceSwitcher", ".workspace-switcher", ["DIV"]],
    ["navigationRail", ".nav-rail", ["NAV"]],
    ["button", ".btn", ["BUTTON"]],
    ["materialIcon", "svg[data-material-symbol]", ["SVG"]],
    ["iconButton", ".icon-btn", ["BUTTON", "SPAN"]],
    ["actionMenu", ".action-menu-wrap", ["SPAN"]],
    ["actionMenu", ".action-menu", ["DIV"]],
    ["actionMenu", ".action-menu-item", ["BUTTON"]],
    ["floatingAction", ".fab", ["BUTTON"]],
    ["badge", ".badge", ["SPAN"]],
    ["tooltip", ".action-tooltip", ["DIV"]],
    ["referencePreview", ".rg-node", ["DIV"]],
    ["referenceGraph", ".rg-graph-view", ["SECTION"]],
    ["previewCollection", ".preview-collection", ["SECTION"]],
    ["insightPanel", ".insight-panel", ["ASIDE"]],
    ["folderStrip", ".folder-strip", ["NAV"]],
    ["previewSpace", ".preview-space", ["SECTION"]],
    ["previewRegion", ".preview-region", ["SECTION"]],
    ["previewMap", ".preview-map", ["SECTION"]],
    ["previewFooter", ".preview-footer", ["DIV"]],
    ["previewOverlay", ".preview-overlay", ["DIV"]],
    ["overviewNavigator", ".overview-navigator", ["SECTION"]],
    ["librarySpace", ".library-space", ["SECTION"]],
    ["libraryTreeWorkspace", ".library-tree-workspace", ["DIV"]],
    ["regionContents", ".region-contents", ["DIV"]],
    ["documentView", ".document-view", ["SECTION"]],
    ["navigationHeading", ".navigation-heading", ["H1", "H2", "H3", "H4", "H5", "H6"]],
    ["editableLabel", ".editable-label", ["SPAN", "STRONG", "H1", "H2", "H3", "H4", "H5", "H6"]],
    ["fingerprint", ".identity-fingerprint", ["CODE"]],
    ["snackbar", ".snackbar", ["DIV", "P"]],
    ["banner", ".banner", ["DIV", "SECTION"]],
    ["progress", ".turn-progress", ["DIV"]],
    ["field", ".field", ["INPUT", "SELECT", "TEXTAREA"]],
    ["fieldGroup", ".field-group", ["DIV"]],
    ["switchControl", ".switch", ["INPUT"]],
    ["colorPicker", ".color-picker", ["DIV"]],
    ["card", ".card", ["ARTICLE", "DIV", "SECTION"]],
    ["summaryText", ".summary-text", ["DIV"]],
    ["turnNote", ".chat-turn-note", ["P"]],
    ["contextLane", ".context-lane", ["SECTION"]],
    ["factsGrid", ".facts-grid", ["DL"]],
    ["statBar", ".stat-bar", ["DIV"]],
    ["codeBlock", ".code-block", ["DIV"]],
    ["list", ".list", ["DIV"]],
    ["listItem", ".list-item", ["DIV", "LI"]],
    ["listSection", ".list-section", ["SECTION"]],
    ["listTile", ".list-tile", ["A", "BUTTON", "DIV", "SECTION"]],
    ["listTile", ".doc-row", ["BUTTON", "DIV"]],
    ["listEmpty", ".list-empty", ["DIV", "P"]],
    ["actionGroup", ".dialog-actions", ["DIV"]],
    ["actionGroup", ".dialog-footer", ["DIV"]],
    ["dialogTitlebar", ".dialog-titlebar", ["DIV", "HEADER"]],
    ["dialogBody", ".dialog-body", ["DIV", "P"]],
    ["dialogToolbar", ".dialog-toolbar", ["DIV"]],
    ["dialogConfirmation", ".dialog-confirmation", ["DIV", "P"]],
    ["dialogShell", ".dialog", ["DIALOG", "DIV"]],
    ["dialogSplitView", ".dialog-split-view", ["DIV", "SECTION"]],
    ["disclosure", ".dialog-disclosure", ["DETAILS"]],
    ["floatingPanel", ".floating-panel", ["ASIDE"]],
    ["inlineEditable", ".inline-editable", ["SPAN", "P"]],
    ["spotlight", ".spotlight", ["ASIDE"]],
    ["scrollRegion", ".scroll-region", ["DIV"]],
    ["timeline", ".timeline", ["DIV"]],
    ["timelineRow", ".timeline__row", ["DIV"]],
    ["versionTimeline", ".version-timeline", ["SECTION"]],
    ["previewSurface", ".preview-surface", ["BUTTON"]],
    ["paneSeparator", ".pane-separator", ["DIV"]],
    ["skillPicker", ".skillpickerbar", ["DIV"]],
    ["commentCompose", ".comment-compose", ["FORM"]],
    ["commentReference", ".msg-comment-ref", ["BUTTON", "DIV"]],
    ["reviewPane", ".reviewpanebar", ["DIV"]],
    ["composer", ".composerbar", ["FORM"]],
    ["chatPane", ".chatpane", ["ASIDE"]],
    ["questionPrompt", ".question-prompt", ["SECTION"]],
    ["modelPicker", ".modelpicker", ["DIV"]],

    ["headerBar", ".headerbar", ["HEADER"]],
    ["pageHeader", ".page-header", ["HEADER"]],
    ["footerBar", ".footerbar", ["FOOTER"]],
    ["footerBar", ".footerbar__status", ["SPAN"]],
    ["footerBar", ".footerbar__version", ["SPAN"]],
    // Themed select roots (issues #469/#482): built at runtime by
    // PapyrusSelect.enhanceSelect from Signal primitives; the contract
    // validates any statically authored instance the same way.
    ["enhanceSelect", ".cselect", ["DIV"]],
    ["enhanceSelect", ".cselect-trigger", ["BUTTON"]],
    ["enhanceSelect", ".cselect-menu", ["DIV"]],
    ["enhanceSelect", ".cselect-opt", ["BUTTON"]],
  ]);

  function resolveDocument(options) {
    const document = options && options.document ? options.document : root.document;
    if (!document || typeof document.createElement !== "function") {
      throw new TypeError("a document is required");
    }
    return document;
  }

  function isNode(document, value) {
    const NodeType = document.defaultView && document.defaultView.Node;
    return NodeType ? value instanceof NodeType : Boolean(value && typeof value.nodeType === "number");
  }

  function classes(value) {
    if (value == null || value === "") return [];
    const values = Array.isArray(value) ? value : String(value).split(/\s+/);
    if (values.some((item) => typeof item !== "string" || !item.trim())) {
      throw new TypeError("className must contain non-empty strings");
    }
    return values.flatMap((item) => item.trim().split(/\s+/));
  }

  function appendContent(parent, content, document) {
    if (content == null) return parent;
    if (Array.isArray(content)) {
      content.forEach((item) => {
        if (Array.isArray(item)) throw new TypeError("content arrays must be flat");
        appendContent(parent, item, document);
      });
      return parent;
    }
    if (isNode(document, content)) {
      parent.appendChild(content);
      return parent;
    }
    if (typeof content === "string" || typeof content === "number") {
      parent.appendChild(document.createTextNode(String(content)));
      return parent;
    }
    throw new TypeError("content must be text, a number, a Node, a flat array, or absent");
  }

  function contentItems(content) {
    return content == null ? [] : (Array.isArray(content) ? content : [content]);
  }

  function node(tagName, options = {}, legacyContent) {
    if (typeof options === "string") options = { className: options, content: legacyContent };
    else if (options == null) options = { content: legacyContent };
    const document = resolveDocument(options);
    if (!/^[a-z][a-z0-9-]*$/i.test(tagName)) throw new TypeError("tagName is invalid");
    const element = document.createElement(tagName);
    classes(options.className).forEach((name) => element.classList.add(name));
    if (options.id) element.id = String(options.id);
    if (options.attributes) {
      Object.entries(options.attributes).forEach(([name, value]) => {
        if (value != null && value !== false) element.setAttribute(name, value === true ? "" : String(value));
      });
    }
    if (options.properties) Object.assign(element, options.properties);
    if (options.on) {
      Object.entries(options.on).forEach(([type, callback]) => {
        if (typeof callback !== "function") throw new TypeError(`event ${type} must be a function`);
        element.addEventListener(type, callback);
      });
    }
    appendContent(element, options.content !== undefined ? options.content : options.text, document);
    return element;
  }

  function button(options = {}, legacyClassName = "btn", legacyAction = null) {
    if (typeof options === "string" || typeof options === "number") {
      options = { text: options, className: legacyClassName, onClick: legacyAction, baseClass: false };
    }
    const document = resolveDocument(options);
    const variant = options.variant || "secondary";
    if (!Object.prototype.hasOwnProperty.call(BUTTON_VARIANTS, variant)) {
      throw new TypeError(`unsupported button variant: ${variant}`);
    }
    const state = options.state == null ? null : options.state;
    if (![null, "stop"].includes(state)) throw new TypeError(`unsupported button state: ${state}`);
    // Issue #1147: an optional leading Material Symbol before the label.
    if (options.leadingSymbol != null && !ICON_PATHS[options.leadingSymbol]) throw new TypeError(`unsupported button symbol: ${options.leadingSymbol}`);
    const label = options.content !== undefined ? options.content : options.text;
    const element = node("button", {
      document,
      className: [
        options.baseClass === false ? "" : "btn",
        BUTTON_VARIANTS[variant],
        state === "stop" ? "btn--stop" : "",
        ...classes(options.className),
      ].filter(Boolean),
      content: options.leadingSymbol == null ? label : [materialIcon({ document, symbol: options.leadingSymbol, size: 18, className: "btn__icon" }), label],
      attributes: { type: options.type || "button", ...(options.attributes || {}) },
    });
    element.disabled = Boolean(options.disabled);
    if (options.onClick) element.addEventListener("click", options.onClick);
    return element;
  }

  button.configure = function configureButton(element, options = {}) {
    if (!element || element.tagName !== "BUTTON") throw new TypeError("button element is required");
    if (options.variant != null) {
      if (!Object.prototype.hasOwnProperty.call(BUTTON_VARIANTS, options.variant)) {
        throw new TypeError(`unsupported button variant: ${options.variant}`);
      }
      element.className = classes(element.className)
        .filter((name) => !BUTTON_VARIANT_CLASSES.includes(name))
        .join(" ");
      if (BUTTON_VARIANTS[options.variant]) element.classList.add(BUTTON_VARIANTS[options.variant]);
    }
    if (Object.prototype.hasOwnProperty.call(options, "state")) {
      if (![null, "stop"].includes(options.state)) throw new TypeError(`unsupported button state: ${options.state}`);
      element.classList.toggle("btn--stop", options.state === "stop");
    }
    if (options.text != null) element.textContent = String(options.text);
    if (options.disabled != null) element.disabled = Boolean(options.disabled);
    return element;
  };

  function materialIcon(options = {}) {
    const document = resolveDocument(options);
    const symbol = options.symbol || "close";
    const iconPath = options.path || ICON_PATHS[symbol];
    if (!iconPath) throw new TypeError(`unsupported material icon: ${symbol}`);
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("data-material-symbol", symbol);
    svg.setAttribute("data-signal-owner", "materialIcon");
    svg.setAttribute("viewBox", options.viewBox || "0 -960 960 960");
    svg.setAttribute("width", String(options.size || 18));
    svg.setAttribute("height", String(options.size || 18));
    svg.setAttribute("fill", "currentColor");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("focusable", "false");
    classes(options.className).forEach((name) => svg.classList.add(name));
    // REQ-PAP-361 / DET-PAP-354: embed the canonical glyph while retaining
    // its theme/state colour through the alpha mask on the same SVG anatomy.
    const encoding = options.encoding || "path";
    if (!["path", "base64"].includes(encoding)) throw new TypeError("unsupported icon encoding");
    if (encoding === "base64") {
      const escape = value => String(value).replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;");
      const asset = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="' + escape(options.viewBox || "0 -960 960 960") + '"><path d="' + escape(iconPath) + '"/></svg>';
      const uri = "url(data:image/svg+xml;base64," + root.btoa(asset) + ")";
      svg.setAttribute("data-icon-encoding", "base64");
      svg.style.backgroundColor = "currentColor";
      svg.style.maskImage = uri;
      svg.style.webkitMaskImage = uri;
      svg.style.maskSize = "contain";
      svg.style.webkitMaskSize = "contain";
      svg.style.maskRepeat = "no-repeat";
      return svg;
    }
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", iconPath);
    svg.appendChild(path);
    return svg;
  }

  function iconButtonBadgeEmpty(content) {
    if (content == null) return true;
    if (typeof content === "number") return content === 0;
    if (typeof content === "string") return String(content).trim() === "" || String(content).trim() === "0";
    return false;
  }

  function iconButtonBadge(options = {}) {
    const document = resolveDocument(options);
    const color = options.color;
    if (!ICON_BUTTON_BADGE_COLORS.includes(color)) {
      throw new TypeError(`unsupported icon button badge color: ${color}`);
    }
    if (iconButtonBadgeEmpty(options.content)) return null;
    return node("span", {
      document,
      className: ["icon-btn__badge", `icon-btn__badge--${color}`, ...classes(options.className)].filter(Boolean),
      content: options.content,
      attributes: {
        "aria-hidden": "true",
        id: options.id || null,
      },
    });
  }

  function iconButton(options = {}) {
    const document = resolveDocument(options);
    if (!options.label) throw new TypeError("icon button label is required");
    // REQ-PAP-357 / DET-PAP-350: optional canonical action hints; old defaults stay quiet.
    const hint = options.tooltip === true ? options.label : options.tooltip == null || options.tooltip === false ? null : options.tooltip;
    if (hint != null && (typeof hint !== "string" || !hint.trim())) throw new TypeError("icon button tooltip must be nonempty text or true");
    if (options.disabledTooltip != null && (typeof options.disabledTooltip !== "string" || !options.disabledTooltip.trim())) throw new TypeError("disabled tooltip must be nonempty text");
    const variant = options.variant || "secondary";
    if (!Object.prototype.hasOwnProperty.call(ICON_BUTTON_VARIANTS, variant)) {
      throw new TypeError(`unsupported icon button variant: ${variant}`);
    }
    const glyph = options.icon || materialIcon({
      document,
      symbol: options.symbol || "close",
      path: options.path,
      size: options.iconSize || 18,
    });
    const overlay = Object.prototype.hasOwnProperty.call(options, "badge") && options.badge
      ? iconButtonBadge({ document, ...options.badge })
      : null;
    const element = node("button", {
      document,
      className: ["icon-btn", ICON_BUTTON_VARIANTS[variant], ...classes(options.className)].filter(Boolean),
      content: overlay ? [glyph, overlay] : glyph,
      attributes: {
        type: options.type || "button",
        "aria-label": options.label,
        title: options.title,
        "data-action-tooltip": hint,
        "data-disabled-tooltip": options.disabledTooltip,
        ...(options.attributes || {}),
      },
    });
    element.disabled = Boolean(options.disabled);
    if (options.onClick) element.addEventListener("click", options.onClick);
    return element;
  }

  const openActionMenus = new WeakMap();

  // Issue #1785 (REQ-PAP-228, DET-PAP-264): where an open menu sits. The pure
  // rule — keep the preferred side when the whole menu fits there, otherwise
  // take the side with more room; never taller than that room; shifted
  // sideways to stay `edge` inside the viewport. Geometry in CSS pixels.
  function overlayPlacement({ anchor, viewport, natural, preferred = "down", align = "start", width = 0, gap = 0, edge = 0 }) {
    const below = Math.max(0, viewport.height - anchor.bottom - gap - edge);
    const above = Math.max(0, anchor.top - gap - edge);
    const other = preferred === "up" ? "down" : "up";
    const first = preferred === "up" ? above : below;
    const second = preferred === "up" ? below : above;
    const side = natural <= first || first >= second ? preferred : other;
    const room = side === preferred ? first : second;
    let left = align === "end" ? anchor.right - width : anchor.left;
    left = Math.max(edge, Math.min(left, viewport.width - edge - width));
    return { side, room, blockSize: Math.min(natural, room), left };
  }

  // A length token resolved to CSS pixels through a hidden probe, because
  // engines differ in what getPropertyValue returns for a custom property.
  function cssPixels(element, name) {
    const probe = element.ownerDocument.createElement("span");
    probe.style.cssText = `position:absolute;visibility:hidden;display:block;inline-size:var(${name});block-size:0;padding:0;border:0`;
    element.appendChild(probe);
    const pixels = probe.offsetWidth;
    probe.remove();
    return pixels;
  }

  // Shows `panel` in the browser's top layer beside `anchor`, so no dialog,
  // card or scrolling area that holds the anchor can cut it off. Without the
  // Popover API (the unit tier) the panel keeps its absolute CSS position.
  function floatingOverlay(anchor, panel, options = {}) {
    const document = panel.ownerDocument;
    const view = document.defaultView;
    const floats = Boolean(view) && typeof panel.showPopover === "function";
    if (floats) panel.setAttribute("popover", "manual");
    let listening = false;
    function place() {
      if (!floats || panel.hidden) return;
      if (!panel.isConnected || !anchor.isConnected) { hide(); return; }
      const rect = anchor.getBoundingClientRect();
      // The floating rule must apply before measuring: without it the panel
      // still wears the popover defaults and its absolute min-width.
      if (!panel.dataset.overlayFloating) panel.dataset.overlayFloating = options.placement === "up" ? "up" : "down";
      panel.style.setProperty("--overlay-anchor-inline-size", `${rect.width}px`);
      panel.style.maxHeight = "";
      const cap = parseFloat(view.getComputedStyle(panel).maxHeight);
      panel.style.maxHeight = "none";
      // Measure at the window's top-left corner: a fixed panel shrinks to the
      // room right of wherever it happens to sit, so its width depends on left.
      panel.style.left = "0px";
      panel.style.top = "0px";
      panel.style.bottom = "auto";
      // Layout sizes, not the client rect: the opening scale-in animation
      // shrinks the rect while it runs.
      const box = { width: panel.offsetWidth, height: panel.offsetHeight };
      const natural = Math.min(box.height, Number.isFinite(cap) ? cap : box.height);
      const viewport = { width: document.documentElement.clientWidth || view.innerWidth, height: view.innerHeight };
      const gap = cssPixels(panel, "--overlay-offset");
      const placement = overlayPlacement({
        anchor: rect, viewport, natural, width: box.width, gap,
        edge: cssPixels(panel, "--space-related"),
        preferred: options.placement === "up" ? "up" : "down",
        align: options.align === "end" ? "end" : "start",
      });
      panel.dataset.overlayFloating = placement.side;
      panel.style.maxHeight = `${placement.blockSize}px`;
      panel.style.left = `${placement.left}px`;
      panel.style.top = placement.side === "down" ? `${rect.bottom + gap}px` : "auto";
      panel.style.bottom = placement.side === "up" ? `${viewport.height - rect.top + gap}px` : "auto";
    }
    function onScroll(event) {
      // Issue #1836: scrolling inside the floating panel itself must not re-measure
      // (clearing max-height resets scrollTop to 0 and snaps the menu back to the top).
      const target = event && event.target;
      if (target && (target === panel || (typeof panel.contains === "function" && panel.contains(target)))) return;
      place();
    }
    function show() {
      panel.hidden = false;
      if (!floats) return;
      if (!panel.matches(":popover-open")) panel.showPopover();
      place();
      if (!listening) {
        listening = true;
        view.addEventListener("scroll", onScroll, true);
        view.addEventListener("resize", place);
      }
    }
    function hide() {
      if (floats) {
        if (listening) {
          listening = false;
          view.removeEventListener("scroll", onScroll, true);
          view.removeEventListener("resize", place);
        }
        if (panel.matches(":popover-open")) panel.hidePopover();
        delete panel.dataset.overlayFloating;
        for (const property of ["max-height", "left", "top", "bottom", "--overlay-anchor-inline-size"]) panel.style.removeProperty(property);
      }
      panel.hidden = true;
    }
    return { show, hide, place };
  }

  function actionMenu(options = {}) {
    const document = resolveDocument(options);
    if (!options.label) throw new TypeError("action menu label is required");
    if (!Array.isArray(options.items) || options.items.length === 0) {
      throw new TypeError("action menu items must be a non-empty array");
    }
    if (options.triggerText != null && (typeof options.triggerText !== "string" || !options.triggerText.trim())) {
      throw new TypeError("action menu triggerText must be nonempty text");
    }
    const wrapper = node("span", {
      document,
      className: ["action-menu-wrap", ...classes(options.className)],
      attributes: options.attributes,
    });
    const triggerAttributes = {
      "aria-haspopup": "menu",
      "aria-expanded": "false",
      ...(options.triggerAttributes || {}),
    };
    const trigger = options.triggerText != null
      ? button({
          document,
          variant: options.variant || "quiet",
          text: options.triggerText,
          disabled: options.disabled,
          className: options.triggerClassName,
          attributes: {
            "aria-label": options.label,
            ...triggerAttributes,
          },
        })
      : iconButton({
          document,
          symbol: options.symbol || "more_vert",
          variant: options.variant || "quiet",
          label: options.label,
          disabled: options.disabled,
          // Issue #1191: a trigger can carry the canonical Icon-button badge.
          ...(options.badge ? { badge: options.badge } : {}),
          attributes: triggerAttributes,
        });
    const menu = node("div", {
      document,
      className: "action-menu",
      attributes: { role: "menu", "aria-label": options.label },
    });
    menu.hidden = true;
    // Issue #1785: the open menu floats in the top layer beside its trigger.
    const overlay = floatingOverlay(trigger, menu, { align: "end" });

    const items = options.items.map((entry) => {
      if (!entry || !entry.id || !entry.label) throw new TypeError("each action menu item requires id and label");
      if (entry.variant != null && entry.variant !== "danger") {
        throw new TypeError(`unsupported action menu item variant: ${entry.variant}`);
      }
      const checkable = typeof entry.checked === "boolean";
      const item = node("button", {
        document,
        className: ["action-menu-item", entry.variant === "danger" ? "action-menu-item--danger" : ""].filter(Boolean),
        content: [
          materialIcon({ document, symbol: entry.symbol || (checkable ? "check" : "chevron_right"), size: 18 }),
          node("span", { document, content: entry.label }),
          entry.badge ? iconButtonBadge({ document, ...entry.badge }) : null,
        ].filter(Boolean),
        attributes: {
          type: "button",
          role: checkable ? "menuitemradio" : "menuitem",
          tabindex: "-1",
          title: entry.title,
          ...(checkable ? { "aria-checked": String(entry.checked) } : {}),
          "data-action-menu-item": entry.id,
          ...(entry.attributes || {}),
        },
      });
      item.disabled = Boolean(entry.disabled);
      item.addEventListener("click", (event) => {
        if (item.disabled) return;
        close(false);
        if (entry.onClick) return entry.onClick(event);
      });
      menu.appendChild(item);
      return item;
    });

    function enabledItems() { return items.filter((item) => !item.disabled); }
    function prevent(event) { if (event && typeof event.preventDefault === "function") event.preventDefault(); }
    function focusAt(index) {
      const enabled = enabledItems();
      if (!enabled.length) return;
      enabled[((index % enabled.length) + enabled.length) % enabled.length].focus();
    }
    function outsidePointer(event) {
      if (!wrapper.contains(event.target)) close(false);
    }
    function close(focusTrigger) {
      if (menu.hidden) return;
      overlay.hide();
      trigger.setAttribute("aria-expanded", "false");
      document.removeEventListener("pointerdown", outsidePointer, true);
      if (openActionMenus.get(document)?.wrapper === wrapper) openActionMenus.delete(document);
      if (focusTrigger && !trigger.disabled) trigger.focus();
    }
    function open(focusIndex = 0) {
      if (trigger.disabled) return;
      const previous = openActionMenus.get(document);
      if (previous && previous.wrapper !== wrapper) previous.close(false);
      overlay.show();
      trigger.setAttribute("aria-expanded", "true");
      openActionMenus.set(document, { wrapper, close });
      document.addEventListener("pointerdown", outsidePointer, true);
      focusAt(focusIndex);
    }

    trigger.addEventListener("click", () => {
      if (menu.hidden) open(0);
      else close(true);
    });
    wrapper.addEventListener("keydown", (event) => {
      const key = event.key;
      if (event.target === trigger && ["ArrowDown", "ArrowUp", "Home", "End"].includes(key)) {
        prevent(event);
        open(key === "ArrowUp" || key === "End" ? -1 : 0);
        return;
      }
      if (menu.hidden) return;
      if (key === "Escape") {
        prevent(event);
        close(true);
        return;
      }
      if (key === "Tab") {
        close(false);
        return;
      }
      if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(key)) return;
      const enabled = enabledItems();
      if (!enabled.length) return;
      prevent(event);
      const current = enabled.indexOf(document.activeElement);
      if (key === "Home") focusAt(0);
      else if (key === "End") focusAt(-1);
      else if (key === "ArrowDown") focusAt(current < 0 ? 0 : current + 1);
      else focusAt(current < 0 ? -1 : current - 1);
    });
    wrapper.append(trigger, menu);
    return wrapper;
  }

  function floatingAction(options = {}) {
    const document = resolveDocument(options);
    if (!options.label) throw new TypeError("floating action label is required");
    return iconButton({
      ...options,
      document,
      variant: "primary",
      symbol: options.symbol || "add",
      iconSize: options.iconSize || 26,
      title: options.title || options.label,
      className: ["fab", ...classes(options.className)],
    });
  }

  function badgeAction(options = {}) {
    const document = resolveDocument(options);
    if (!options.label) throw new TypeError("badge action label is required");
    const element = node("button", {
      document,
      className: ["badge__action", options.danger ? "badge__action--danger" : "", ...classes(options.className)].filter(Boolean),
      content: options.icon || materialIcon({ document, symbol: options.symbol || (options.danger ? "close" : "chevron_right"), size: options.iconSize || 16 }),
      attributes: {
        type: options.type || "button",
        "aria-label": options.label,
        "data-action-tooltip": options.tooltip || options.label,
        ...(options.attributes || {}),
      },
    });
    element.disabled = Boolean(options.disabled);
    if (options.onClick) element.addEventListener("click", options.onClick);
    return element;
  }

  function badgeLeading(options = {}) {
    const document = resolveDocument(options);
    const icon = options.icon || materialIcon({
      document,
      symbol: options.symbol || "folder",
      path: options.path,
      size: options.iconSize || 16,
    });
    if (options.action) {
      return badgeAction({
        document,
        ...options.action,
        icon,
        className: ["badge__action--leading", ...classes(options.action.className)],
      });
    }
    return node("span", {
      document,
      className: ["badge__leading", ...classes(options.className)],
      content: icon,
      attributes: { "aria-hidden": "true" },
    });
  }

  function renderBadgeContent(element, options, document) {
    const content = options.content !== undefined ? options.content : options.text;
    const leading = options.leading ? badgeLeading({ document, ...options.leading }) : null;
    const trailing = options.action ? badgeAction({ document, ...options.action }) : null;
    element.replaceChildren();
    if (leading || trailing) {
      if (leading) element.append(leading);
      element.append(node("span", { document, className: "badge__label", content }));
      if (trailing) element.append(trailing);
    } else {
      appendContent(element, content, document);
    }
    element.classList.toggle("badge--leading", Boolean(leading));
    element.classList.toggle("badge--leading-action", Boolean(options.leading && options.leading.action));
    element.classList.toggle("badge--action", Boolean(trailing));
  }

  function badge(options = {}, legacyVariant = "outline") {
    if (typeof options === "string" || typeof options === "number") options = { text: options, variant: legacyVariant };
    const document = resolveDocument(options);
    const variant = options.variant || "outline";
    if (!BADGE_VARIANTS.has(variant)) throw new TypeError(`unsupported badge variant: ${variant}`);
    const hasAction = Boolean(options.action || (options.leading && options.leading.action));
    const tooltipText = (hasAction || options.tooltip == null) ? "" : String(options.tooltip).trim();
    const hasExplicitTabIndex = options.tabIndex != null
      || Object.prototype.hasOwnProperty.call(options.attributes || {}, "tabindex");
    const generatedTooltipTabstop = Boolean(tooltipText && !hasAction && !hasExplicitTabIndex);
    const tabIndex = generatedTooltipTabstop
      ? "0"
      : (options.tabIndex != null ? options.tabIndex : (options.attributes || {}).tabindex);
    const element = node("span", {
      document,
      className: ["badge", `badge--${variant}`, ...classes(options.className)].filter(Boolean),
      attributes: {
        ...(options.attributes || {}),
        "data-info-tooltip": tooltipText || null,
        tabindex: tabIndex,
        "data-signal-tooltip-tabstop": generatedTooltipTabstop ? "true" : null,
      },
    });
    renderBadgeContent(element, options, document);
    return element;
  }

  badge.configure = function configureBadge(element, options = {}) {
    if (!element || element.tagName !== "SPAN") throw new TypeError("badge element is required");
    const variant = options.variant || "outline";
    if (!BADGE_VARIANTS.has(variant)) throw new TypeError(`unsupported badge variant: ${variant}`);
    element.className = classes(element.className)
      .filter((name) => !BADGE_VARIANTS.has(name.replace(/^badge--/, "")))
      .concat(`badge--${variant}`)
      .join(" ");
    if (!element.classList.contains("badge")) element.classList.add("badge");
    const changesStructure = Object.prototype.hasOwnProperty.call(options, "leading")
      || Object.prototype.hasOwnProperty.call(options, "action");
    const changesContent = Object.prototype.hasOwnProperty.call(options, "text")
      || Object.prototype.hasOwnProperty.call(options, "content");
    if (changesStructure) {
      renderBadgeContent(element, options, element.ownerDocument);
    } else if (changesContent) {
      const content = options.content !== undefined ? options.content : options.text;
      const label = Array.from(element.children || [])
        .find((child) => child.classList && child.classList.contains("badge__label"));
      if (label) {
        label.replaceChildren();
        appendContent(label, content, element.ownerDocument);
      } else {
        element.replaceChildren();
        appendContent(element, content, element.ownerDocument);
      }
    }
    if (Object.prototype.hasOwnProperty.call(options, "tooltip")) {
      const tooltipText = options.tooltip == null ? "" : String(options.tooltip).trim();
      if (tooltipText && !element.classList.contains("badge--action")) {
        element.setAttribute("data-info-tooltip", tooltipText);
      }
      else element.removeAttribute("data-info-tooltip");
    }
    const hasAction = element.classList.contains("badge--action")
      || element.classList.contains("badge--leading-action");
    if (hasAction) element.removeAttribute("data-info-tooltip");
    const hasTooltip = Boolean(String(element.getAttribute("data-info-tooltip") || "").trim());
    const generatedTooltipTabstop = element.getAttribute("data-signal-tooltip-tabstop") === "true";
    if (!hasTooltip || hasAction) {
      if (generatedTooltipTabstop) {
        element.removeAttribute("tabindex");
        element.removeAttribute("data-signal-tooltip-tabstop");
      }
    } else if (element.getAttribute("tabindex") == null) {
      element.setAttribute("tabindex", "0");
      element.setAttribute("data-signal-tooltip-tabstop", "true");
    }
    if (options.hidden != null) element.hidden = Boolean(options.hidden);
    return element;
  };

  function tooltip(options = {}) {
    const document = resolveDocument(options);
    const hidden = options.hidden !== false;
    const element = node("div", {
      document,
      id: options.id,
      className: ["action-tooltip", ...classes(options.className)],
      content: options.content !== undefined ? options.content : options.text,
      attributes: {
        ...(options.attributes || {}),
        role: "tooltip",
        "aria-hidden": String(hidden),
        "data-side": options.side || null,
      },
    });
    element.hidden = hidden;
    return element;
  }

  tooltip.configure = function configureTooltip(element, options = {}) {
    if (!element || element.tagName !== "DIV" || !element.classList.contains("action-tooltip")) {
      throw new TypeError("tooltip element is required");
    }
    if (Object.prototype.hasOwnProperty.call(options, "text")
      || Object.prototype.hasOwnProperty.call(options, "content")) {
      const content = options.content !== undefined ? options.content : options.text;
      element.replaceChildren();
      appendContent(element, content, element.ownerDocument);
    }
    if (Object.prototype.hasOwnProperty.call(options, "hidden")) {
      element.hidden = Boolean(options.hidden);
      element.setAttribute("aria-hidden", String(element.hidden));
    }
    if (Object.prototype.hasOwnProperty.call(options, "side")) {
      if (options.side) element.setAttribute("data-side", options.side);
      else element.removeAttribute("data-side");
    }
    return element;
  };

  const editableBindings = new WeakMap();
  const DEFAULT_EDITABLE_TOOLTIP = "Editable name.";

  function editableLabel(options = {}) {
    const document = resolveDocument(options);
    if (options.text == null) throw new TypeError("editable label text is required");
    const readOnly = Boolean(options.readOnly);
    if (readOnly && typeof options.onEdited === "function") {
      throw new TypeError("read-only editable label cannot accept onEdited");
    }
    const typography = options.typography || "body";
    if (!new Set(["body", "lead"]).has(typography)) throw new TypeError(`unsupported editable label typography: ${typography}`);
    const tagName = String(options.tagName || "span").toLowerCase();
    if (!new Set(["span", "strong", "h1", "h2", "h3", "h4", "h5", "h6"]).has(tagName)) {
      throw new TypeError(`unsupported editable label tag: ${tagName}`);
    }
    const text = node("span", {
      document,
      className: "editable-label__text",
      text: options.text,
    });
    const attributes = { ...(options.attributes || {}) };
    if (readOnly) attributes["data-readonly"] = "";
    const element = node(tagName, {
      document,
      className: ["editable-label", `editable-label--${typography}`, readOnly ? "editable-label--readonly" : "", ...classes(options.className)].filter(Boolean),
      content: text,
      attributes,
    });
    if (typeof options.onEdited === "function") editableLabel.bind(element, options);
    else if (options.tooltip) {
      const hint = String(options.tooltip).trim();
      if (hint) {
        element.setAttribute("data-info-tooltip", hint);
        if (element.getAttribute("tabindex") == null) element.setAttribute("tabindex", "0");
      }
    }
    return element;
  }

  function inlineEditorOwner() {
    return root.PapyrusInlineNameEdit;
  }

  function bindEditableLabel(element, options = {}) {
    if (!element || typeof options.onEdited !== "function") {
      throw new TypeError("editableLabel.bind requires an element and onEdited");
    }
    if (element.getAttribute("data-readonly") != null) {
      throw new TypeError("read-only editable label cannot be bound");
    }
    const typography = element.classList.contains("editable-label--lead") ? "lead" : (options.typography || "body");
    const tooltipText = Object.prototype.hasOwnProperty.call(options, "tooltip")
      ? (options.tooltip == null ? "" : String(options.tooltip).trim())
      : DEFAULT_EDITABLE_TOOLTIP;
    if (tooltipText) {
      element.setAttribute("data-info-tooltip", tooltipText);
      if (element.getAttribute("tabindex") == null) element.setAttribute("tabindex", "0");
    } else {
      element.removeAttribute("data-info-tooltip");
    }
    if (!element.getAttribute("aria-description") && !options.attributes?.["aria-description"]) {
      element.setAttribute("aria-description", tooltipText || DEFAULT_EDITABLE_TOOLTIP);
    }
    const labels = options.commitLabels || {};
    const binding = {
      onEdited: options.onEdited,
      onFinish: options.onFinish,
      typography,
      kind: options.kind || "name",
      maxLength: options.maxLength || 255,
      validate: options.validate,
      commitUnchanged: Boolean(options.commitUnchanged),
      label: labels.label || options.label || "Edit name",
      saveLabel: labels.saveLabel || options.saveLabel || "Save",
      cancelLabel: labels.cancelLabel || options.cancelLabel || "Cancel",
      busyLabel: labels.busyLabel || options.busyLabel || "Saving changes…",
      emptyError: labels.emptyError || options.emptyError || "Enter a name.",
      tooLongError: labels.tooLongError || options.tooLongError || "That name is too long.",
    };
    editableBindings.set(element, binding);
    if (element.dataset.editableBound) return element;
    element.dataset.editableBound = "true";
    const SLOP = 8;
    const HOLD_MS = 500;
    let pressX = 0;
    let pressY = 0;
    let pressStartedAt = 0;
    let pressEligible = false;
    const now = () => (root.performance && root.performance.now ? root.performance.now() : Date.now());
    const listGesture = () => {
      const row = element.closest(".list-item");
      const state = row && row.getAttribute("data-list-interaction") || "";
      return state.indexOf("swipe") === 0 || state === "drag";
    };
    const clear = () => { pressEligible = false; };
    const start = (event) => {
      if (listGesture()) { clear(); return; }
      if (event) {
        if (event.preventDefault) event.preventDefault();
        if (event.stopPropagation) event.stopPropagation();
      }
      clear();
      editableLabel.start(element);
    };
    const suppressFollowingClick = () => {
      const row = element.closest(".list-item") || element;
      const block = (event) => {
        event.preventDefault();
        event.stopPropagation();
      };
      row.addEventListener("click", block, true);
      if (root.setTimeout) root.setTimeout(() => row.removeEventListener("click", block, true), 0);
    };
    let watchedRow = null;
    const watchRow = () => {
      const row = element.closest(".list-item");
      if (!row || watchedRow === row) return;
      watchedRow = row;
      row.addEventListener("pointermove", (event) => {
        if (listGesture()) { clear(); return; }
        if (Math.max(Math.abs((event.clientX || 0) - pressX), Math.abs((event.clientY || 0) - pressY)) >= SLOP) clear();
      });
      row.addEventListener("pointerup", (event) => {
        const held = pressEligible && now() - pressStartedAt >= HOLD_MS;
        const eligible = pressEligible && !listGesture();
        clear();
        if (held && eligible) {
          suppressFollowingClick();
          start(event);
        }
      });
      row.addEventListener("pointercancel", clear);
      row.addEventListener("dblclick", (event) => {
        if (event.target && event.target.closest
          && event.target.closest("[data-list-reorder-handle], .icon-btn, .list-item__rail, .inline-name-edit")) return;
        start(event);
      });
      row.addEventListener("keydown", (event) => {
        if (event.key === "F2") start(event);
      });
    };
    element.addEventListener("pointerdown", (event) => {
      watchRow();
      if (event.button) return;
      if (event.target && event.target.closest && event.target.closest(".inline-name-edit")) return;
      pressX = event.clientX || 0;
      pressY = event.clientY || 0;
      pressStartedAt = now();
      pressEligible = true;
      if (element.setPointerCapture && event.pointerId != null) {
        try { element.setPointerCapture(event.pointerId); } catch (_error) { /* capture is optional */ }
      }
    });
    element.addEventListener("pointermove", (event) => {
      if (listGesture()) { clear(); return; }
      if (Math.max(Math.abs((event.clientX || 0) - pressX), Math.abs((event.clientY || 0) - pressY)) >= SLOP) clear();
    });
    element.addEventListener("pointerup", (event) => {
      const held = pressEligible && now() - pressStartedAt >= HOLD_MS;
      const eligible = pressEligible && !listGesture();
      clear();
      if (held && eligible) {
        suppressFollowingClick();
        start(event);
      }
    });
    element.addEventListener("pointercancel", clear);
    element.addEventListener("dblclick", (event) => {
      if (event.target && event.target.closest
        && event.target.closest("[data-list-reorder-handle], .icon-btn, .list-item__rail, .inline-name-edit")) return;
      start(event);
    });
    element.addEventListener("keydown", (event) => {
      if (event.key === "F2") start(event);
    });
    watchRow();
    return element;
  }

  function startEditableLabel(element) {
    if (element && element.getAttribute && element.getAttribute("data-readonly") != null) return null;
    const binding = element && editableBindings.get(element);
    if (!binding) return null;
    const Inline = inlineEditorOwner();
    if (!Inline || typeof Inline.createInlineNameEdit !== "function") return null;
    const textNode = element.querySelector(".editable-label__text");
    const value = textNode ? textNode.textContent : element.textContent;
    const parent = element.parentNode;
    const next = element.nextSibling;
    const editor = Inline.createInlineNameEdit({
      document: element.ownerDocument,
      Signal: { node, field, iconButton, progress },
      kind: binding.kind,
      value,
      typography: binding.typography,
      maxLength: binding.maxLength,
      validate: binding.validate,
      commitUnchanged: binding.commitUnchanged,
      label: binding.label,
      saveLabel: binding.saveLabel,
      cancelLabel: binding.cancelLabel,
      busyLabel: binding.busyLabel,
      emptyError: binding.emptyError,
      tooLongError: binding.tooLongError,
      commit: (name) => binding.onEdited(name),
      finish: (reason) => {
        if (reason === "saved") {
          const nextValue = editor.state.value().trim();
          if (textNode) textNode.textContent = nextValue;
        }
        if (next && next.parentNode === parent) parent.insertBefore(element, next);
        else if (parent) parent.appendChild(element);
        if (binding.onFinish) binding.onFinish(reason);
      },
    });
    if (!editor) return null;
    element.replaceWith(editor.root);
    return editor;
  }

  editableLabel.bind = bindEditableLabel;
  editableLabel.start = startEditableLabel;

  function fingerprint(options = {}) {
    const document = resolveDocument(options);
    if (options.value == null) throw new TypeError("fingerprint value is required");
    const value = String(options.value);
    const label = options.label || "Identity fingerprint";
    const accessibleName = options.accessibleName || `${label}: ${value}`;
    const tooltip = Object.prototype.hasOwnProperty.call(options, "tooltip") ? options.tooltip : label;
    const displayed = options.full || value.length <= 24 ? value : `${value.slice(0, 8)}…${value.slice(-8)}`;
    return node("code", {
      document,
      className: ["identity-fingerprint", options.full ? "identity-fingerprint--full" : "", ...classes(options.className)].filter(Boolean),
      content: displayed,
      attributes: {
        tabindex: options.tabIndex == null ? "0" : options.tabIndex,
        "aria-label": accessibleName,
        "data-info-tooltip": tooltip || null,
        ...(options.attributes || {}),
      },
    });
  }

  function hasContent(value) {
    return value != null && (!Array.isArray(value) || value.length > 0);
  }

  function composeCardContent(element, options = {}) {
    const document = resolveDocument(options);
    if (!isNode(document, element)) throw new TypeError("Card content root must be a Node");
    // REQ-PAP-357 / DET-PAP-350: navigation previews put their media first.
    const contentOrder = options.contentOrder || "standard";
    const contextVisibility = options.contextActionsVisibility || "automatic";
    if (!["standard", "preview"].includes(contentOrder)) throw new TypeError("unsupported Card content order");
    if (!["automatic", "coarse"].includes(contextVisibility)) throw new TypeError("unsupported Card context visibility");
    const surface = options.surface || "panel";
    if (!CARD_SURFACES.has(surface)) throw new TypeError(`unsupported Card surface: ${surface}`);
    if (options.framed === false && surface !== "panel") {
      throw new TypeError("frameless Card content cannot select a surface");
    }
    if (options.overflow != null && (options.overflow !== "visible" || options.framed !== false)) throw new TypeError("Card overflow is only 'visible' on frameless content");
    if (options.framed === false) {
      element.classList.add("card-content", "card-content--frameless");
      if (options.overflow === "visible") element.classList.add("card-content--overflow-visible");
    } else {
      element.classList.add("card", "card-content");
      if (surface !== "panel") element.classList.add(`card--surface-${surface}`);
    }
    if (contentOrder === "preview") element.classList.add("card-content--preview");
    if (contextVisibility === "coarse") element.classList.add("card-content--coarse-actions");
    let title = options.titleNode;
    if (title == null && options.title != null) {
      title = heading(document, options.headingLevel || 3, options.title, null, options.titleId);
    }
    if (title != null && !isNode(document, title)) throw new TypeError("Card titleNode must be a Node");
    if (title) {
      title.classList.add("card__title", "lead");
      classes(options.titleClassName).forEach((name) => title.classList.add(name));
    }

    const leading = hasContent(options.leading)
      ? node("div", { document, className: "card__leading", content: options.leading })
      : null;
    const titleCopy = options.eyebrow == null ? title : node("div", {
      document,
      className: "card__title-copy",
      content: [node("span", { document, className: "eyebrow", content: options.eyebrow }), title].filter(Boolean),
    });
    const badges = hasContent(options.badges)
      ? node("div", { document, className: "card__badges", content: options.badges })
      : null;
    let control = null;
    if (hasContent(options.control) && hasContent(options.contextActions)) {
      throw new TypeError("Card contextActions excludes header control");
    }
    if (hasContent(options.control)) {
      if (!isNode(document, options.control)
        || !(options.control.classList.contains("icon-btn")
          || (options.control.classList.contains("control")
            && Array.from(options.control.children).some((child) => child.classList.contains("switch"))))) {
        throw new TypeError("Card control must be a Signal Switch or Icon button");
      }
      control = node("div", {
        document,
        className: ["card__control", options.control.classList.contains("icon-btn") ? "card__control--icon" : ""].filter(Boolean),
        content: options.control,
      });
    }
    const headline = control && (leading || titleCopy || badges) ? node("div", {
      document,
      className: "card__headline",
      content: [leading, titleCopy, badges].filter(Boolean),
    }) : null;
    const header = leading || titleCopy || badges || control ? node("header", {
      document,
      className: ["card__header", control ? "card__header--controlled" : ""].filter(Boolean),
      content: control
        ? [headline, control].filter(Boolean)
        : [leading, titleCopy, badges].filter(Boolean),
    }) : null;
    const supporting = hasContent(options.supporting)
      ? node("div", { document, className: "card__supporting", content: options.supporting })
      : null;
    const content = hasContent(options.content)
      ? node("div", { document, className: ["card__content", ...classes(options.contentClassName)], content: options.content })
      : null;
    const actions = hasContent(options.actions)
      ? node("div", { document, className: "card__actions", content: options.actions })
      : null;
    const contextActions = hasContent(options.contextActions)
      ? node("div", { document, className: "card__context-actions", content: options.contextActions })
      : null;
    appendContent(element, (contentOrder === "preview"
      ? [content, header, supporting, actions, contextActions]
      : [header, supporting, content, actions, contextActions]).filter(Boolean), document);
    return element;
  }

  // REQ-PAP-313 / DET-PAP-308: shared parking/working destination surface.
  function slotNodes(document, value, label) {
    const items = contentItems(value);
    if (!items.length) throw new TypeError(`${label} must be a Node`);
    items.forEach((item) => {
      if (!isNode(document, item)) throw new TypeError(`${label} must be a Node`);
    });
    return items;
  }

  function contextLane(options = {}) {
    const kind = options.kind;
    if (kind !== "parking" && kind !== "working") {
      throw new TypeError("contextLane kind must be parking or working");
    }
    const document = resolveDocument(options);
    const heading = slotNodes(document, options.heading, "contextLane heading");
    const description = options.description == null ? [] : slotNodes(document, options.description, "contextLane description");
    const content = options.content == null || (Array.isArray(options.content) && options.content.length === 0)
      ? []
      : slotNodes(document, options.content, "contextLane content");
    const element = node("section", {
      document,
      className: ["context-lane", `context-lane--${kind}`, ...classes(options.className)],
      attributes: { "data-context-kind": kind, ...(options.attributes || {}) },
      content: [
        node("div", { document, className: "context-lane__heading", content: heading }),
        ...(description.length ? [node("div", { document, className: "context-lane__description", content: description })] : []),
        node("div", { document, className: "context-lane__content", content }),
      ],
    });
    if (options.dropActive) element.setAttribute("data-drop-active", "true");
    return element;
  }

  contextLane.configure = function configureContextLane(element, options = {}) {
    if (!element || !String(element.className || "").split(/\s+/).includes("context-lane")) {
      throw new TypeError("contextLane element is required");
    }
    if (Object.prototype.hasOwnProperty.call(options, "dropActive")) {
      if (options.dropActive) element.setAttribute("data-drop-active", "true");
      else element.removeAttribute("data-drop-active");
    }
    return element;
  };

  // DET-PAP-316: shared composer-context translation for acknowledged lane moves.
  contextLane.animateMove = function animateContextMove(element, from) {
    if (!from || !element || typeof element.animate !== "function") return null;
    const view = element.ownerDocument.defaultView;
    if (view.matchMedia("(prefers-reduced-motion: reduce)").matches) return null;
    const to = element.getBoundingClientRect(), x = from.left - to.left, y = from.top - to.top;
    if (!x && !y) return null;
    const tokens = view.getComputedStyle(element), duration = tokens.getPropertyValue("--motion-layout-duration").trim();
    return element.animate([{transform: `translate(${x}px, ${y}px)`}, {transform: "translate(0px, 0px)"}], {
      duration: parseFloat(duration) * (duration.endsWith("ms") ? 1 : 1000),
      easing: tokens.getPropertyValue("--motion-enter-easing").trim()
    });
  };

  // DET-PAP-316: complete-card arrival state; timing and paint belong to Signal.
  const contextArrivalTimers = new WeakMap();
  contextLane.markArrival = function markContextArrival(element) {
    if (!element || !element.isConnected) return;
    const view = element.ownerDocument.defaultView;
    const previous = contextArrivalTimers.get(element);
    if (previous !== undefined) view.clearTimeout(previous);
    element.setAttribute("data-context-arrival", "true");
    const duration = view.getComputedStyle(element).animationDuration;
    const milliseconds = parseFloat(duration) * (duration.endsWith("ms") ? 1 : 1000);
    contextArrivalTimers.set(element, view.setTimeout(() => {
      element.removeAttribute("data-context-arrival");
      contextArrivalTimers.delete(element);
    }, milliseconds));
  };

  function snackbar(options = {}) {
    const document = resolveDocument(options);
    const kind = options.kind || "info";
    if (!["info", "live", "success", "error"].includes(kind)) throw new TypeError(`unsupported snackbar kind: ${kind}`);
    const role = options.role || (kind === "error" ? "alert" : "status");
    const element = node(options.tagName || "div", {
      document,
      className: ["snackbar", ...classes(options.className)],
      attributes: {
        role,
        "aria-live": options.live || (kind === "error" ? "assertive" : "polite"),
        "aria-atomic": options.atomic === false ? "false" : "true",
        "data-kind": kind,
        ...(options.attributes || {}),
      },
    });
    composeCardContent(element, {
      document,
      framed: false,
      title: options.title,
      badges: options.badges,
      supporting: options.supporting !== undefined
        ? options.supporting
        : (options.content !== undefined ? options.content : options.text),
      content: options.body,
      actions: options.actions,
    });
    element.hidden = Boolean(options.hidden);
    return element;
  }

  function banner(options = {}) {
    const document = resolveDocument(options);
    const copy = node("span", {
      document,
      className: "banner-text",
      content: [
        options.title == null ? null : node("strong", { document, content: options.title }),
        options.detail == null ? null : node("small", { document, content: options.detail }),
      ].filter(Boolean),
    });
    return node(options.tagName || "div", {
      document,
      // Issue #1100: a reading banner carries text to read (model feedback), not
      // a status: its label stays small and muted, its text is body size.
      className: ["banner", options.info ? "banner--info" : "", options.reading ? "banner--reading" : "", ...classes(options.className)].filter(Boolean),
      content: [options.icon, copy, options.trailing].filter(Boolean),
      attributes: options.attributes,
    });
  }

  function progress(options = {}) {
    const document = resolveDocument(options);
    const variant = options.variant || "primary";
    if (!["primary", "live"].includes(variant)) throw new TypeError("progress variant must be primary or live");
    const numericValue = options.value == null ? null : Number(options.value);
    const numericMax = options.max == null ? null : Number(options.max);
    const determinate = Number.isFinite(numericValue) && Number.isFinite(numericMax) && numericMax >= 0;
    const attributes = determinate
      ? { role: "progressbar", "aria-valuemin": "0", "aria-valuenow": String(Math.max(0, Math.min(numericValue, numericMax))), "aria-valuemax": String(numericMax), ...(options.attributes || {}) }
      : { role: options.role || "status", "aria-live": options.live || "polite", ...(options.attributes || {}) };
    const track = node("span", { document, className: "track", attributes: { "aria-hidden": "true" } });
    if (determinate && track.style && track.style.setProperty) {
      track.style.setProperty("--progress-value", String(numericMax === 0 ? 1 : numericValue / numericMax));
    } else if (track.style && track.style.setProperty) {
      // Issue #903: every indeterminate stripe runs on the document's clock, so
      // a re-rendered progress node continues the sweep instead of restarting
      // it — a dialog that refreshes every 500 ms still crosses the whole bar.
      const view = document.defaultView || {};
      const clock = view.document && view.document.timeline && Number.isFinite(view.document.timeline.currentTime)
        ? view.document.timeline.currentTime
        : view.performance && typeof view.performance.now === "function" ? view.performance.now() : 0;
      track.style.setProperty("--progress-phase", `-${Math.max(0, Math.round(clock))}ms`);
    }
    let detail = null;
    if (options.label != null && options.label !== "") {
      if (isNode(document, options.label)) {
        detail = options.label;
        detail.classList.add("turn-progress__detail");
      } else {
        detail = node("span", { document, className: "turn-progress__detail", content: options.label });
      }
    }
    return node(options.tagName || "div", {
      document,
      className: ["turn-progress", variant === "live" ? "turn-progress--live" : "", determinate ? "turn-progress--determinate" : "", ...classes(options.className)].filter(Boolean),
      content: [track, detail].filter(Boolean),
      attributes,
    });
  }

  // Issue #1308 / DET-PAP-341: a mounted progress node is updated in place, so
  // its indeterminate sweep keeps running while its owner refreshes the label
  // (moving or rebuilding the node restarts the CSS animation). Returns false,
  // changing nothing, when the node is not a Progress indicator or its kind
  // (determinate or indeterminate, primary or live) differs; the caller then
  // builds a new node once.
  progress.update = function updateProgress(element, options = {}) {
    if (!element || !element.classList || !element.classList.contains("turn-progress")) return false;
    const document = element.ownerDocument || resolveDocument(options);
    const variant = options.variant || "primary";
    if (!["primary", "live"].includes(variant)) throw new TypeError("progress variant must be primary or live");
    const numericValue = options.value == null ? null : Number(options.value);
    const numericMax = options.max == null ? null : Number(options.max);
    const determinate = Number.isFinite(numericValue) && Number.isFinite(numericMax) && numericMax >= 0;
    if (element.classList.contains("turn-progress--determinate") !== determinate) return false;
    if (element.classList.contains("turn-progress--live") !== (variant === "live")) return false;
    const track = element.querySelector(".track");
    if (determinate) {
      element.setAttribute("aria-valuenow", String(Math.max(0, Math.min(numericValue, numericMax))));
      element.setAttribute("aria-valuemax", String(numericMax));
      if (track && track.style && track.style.setProperty) track.style.setProperty("--progress-value", String(numericMax === 0 ? 1 : numericValue / numericMax));
    }
    let detail = element.querySelector(".turn-progress__detail");
    if (options.label == null || options.label === "") {
      if (detail) detail.remove();
    } else if (isNode(document, options.label)) {
      options.label.classList.add("turn-progress__detail");
      if (detail) detail.replaceWith(options.label); else element.append(options.label);
    } else if (detail) {
      if (detail.textContent !== String(options.label)) detail.textContent = String(options.label);
    } else {
      detail = node("span", { document, className: "turn-progress__detail", content: options.label });
      element.append(detail);
    }
    for (const [name, value] of Object.entries(options.attributes || {})) {
      if (value == null || value === false) element.removeAttribute(name);
      else if (element.getAttribute(name) !== String(value)) element.setAttribute(name, String(value));
    }
    return true;
  };

  function field(options = {}) {
    const document = resolveDocument(options);
    const tagName = options.tagName || "input";
    if (!["input", "textarea", "select"].includes(tagName)) throw new TypeError("field tagName must be input, textarea, or select");
    // REQ-PAP-387 / DET-PAP-383 (issue #1486): integrated is the composer's
    // borderless entry surface.
    if (options.variant != null && options.variant !== "integrated") throw new TypeError("unsupported field variant");
    const attributes = { ...(options.attributes || {}) };
    if (tagName === "input") attributes.type = options.type || attributes.type || "text";
    if (options.name != null) attributes.name = options.name;
    if (options.label != null) attributes["aria-label"] = options.label;
    if (options.placeholder != null) attributes.placeholder = options.placeholder;
    if (options.autocomplete != null) attributes.autocomplete = options.autocomplete;
    if (options.maxLength != null) attributes.maxlength = options.maxLength;
    if (options.rows != null) attributes.rows = options.rows;
    const element = node(tagName, {
      document,
      className: ["field", ...(options.variant === "integrated" ? ["field--integrated"] : []), ...classes(options.className)],
      content: options.content,
      attributes,
    });
    if (options.value != null) element.value = String(options.value);
    element.disabled = Boolean(options.disabled);
    if (options.required) element.required = true;
    if (options.readOnly) element.readOnly = true;
    if (options.onInput) element.addEventListener("input", options.onInput);
    if (options.onChange) element.addEventListener("change", options.onChange);
    return element;
  }

  function fieldGroup(options = {}) {
    const document = resolveDocument(options);
    if (!isNode(document, options.control)) throw new TypeError("fieldGroup requires a control Node");
    const label = options.label == null ? null : node(options.labelFor ? "label" : "span", {
      document,
      className: options.labelFor ? null : "field-group-label",
      content: options.label,
      attributes: options.labelFor ? { for: options.labelFor } : null,
    });
    const supporting = options.supporting == null ? null : node("p", { document, className: "caption", content: options.supporting });
    const error = options.error == null ? null : node("p", { document, className: "field-group-error", content: options.error, attributes: { role: "alert" } });
    return node(options.tagName || "div", {
      document,
      className: ["field-group", ...classes(options.className)],
      content: [label, options.control, supporting, error].filter(Boolean),
      attributes: options.attributes,
    });
  }

  function factsGrid(options = {}) {
    if (Array.isArray(options)) options = { facts: options.map(([label, value]) => ({ label, value: value == null ? "—" : value })) };
    const document = resolveDocument(options);
    if (!Array.isArray(options.facts)) throw new TypeError("facts must be an array");
    const density = options.density == null ? "default" : options.density;
    if (!["default", "compact"].includes(density)) throw new TypeError(`unsupported Facts-grid density: ${density}`);
    if (options.inset != null && typeof options.inset !== "boolean") throw new TypeError("Facts-grid inset must be boolean");
    const facts = options.facts.map((fact) => {
      if (!fact || fact.label == null) throw new TypeError("each fact requires a label");
      return node("div", {
        document,
        className: "fact",
        content: [
          node("dt", { document, content: fact.label }),
          node("dd", { document, content: fact.value, attributes: fact.attributes }),
        ],
      });
    });
    return node("dl", {
      document,
      className: ["facts-grid", density === "compact" ? "facts-grid--compact" : "", options.inset ? "facts-grid--inset" : "", ...classes(options.className)].filter(Boolean),
      content: facts,
    });
  }

  function statBar(options = {}) {
    const document = resolveDocument(options);
    if (!Array.isArray(options.segments)) throw new TypeError("statBar segments must be an array");
    const showLegend = options.showLegend !== false;
    const positive = options.segments.filter((seg) => Number(seg && seg.value) > 0);
    const sum = positive.reduce((acc, seg) => acc + Number(seg.value), 0);
    const scaleTotal = options.scaleTotal != null ? Number(options.scaleTotal) : sum;
    const header = (options.title || options.meta)
      ? node("div", {
          document,
          className: "stat-bar__header",
          content: [
            options.title ? node("span", { document, className: "stat-bar__title", text: String(options.title) }) : null,
            options.meta ? node("span", { document, className: "stat-bar__meta", text: String(options.meta) }) : null,
          ].filter(Boolean),
        })
      : null;
    const track = (sum > 0 && scaleTotal > 0)
      ? (() => {
          const fillPct = Math.max(2, Math.min(100, (sum / scaleTotal) * 100));
          const segNodes = positive.map((seg) => node("span", {
            document,
            className: ["stat-bar__seg", seg.tone ? `stat-bar__seg--${seg.tone}` : ""].filter(Boolean),
            attributes: {
              style: `flex: ${Number(seg.value)} 1 0%;`,
              title: `${seg.label}: ${seg.valueText != null ? String(seg.valueText) : String(seg.value)}`,
            },
          }));
          const fill = node("div", {
            document,
            className: "stat-bar__fill",
            content: segNodes,
            attributes: { style: `inline-size: ${fillPct.toFixed(2)}%;` },
          });
          return node("div", {
            document,
            className: "stat-bar__track",
            content: fill,
            attributes: { role: "img", "aria-label": options.label || options.title || "Usage distribution" },
          });
        })()
      : null;
    const legendItems = showLegend ? options.segments.filter((seg) => seg && seg.inLegend !== false) : [];
    const legend = legendItems.length
      ? node("ul", {
          document,
          className: "stat-legend",
          content: legendItems.map((seg) => node("li", {
            document,
            className: "stat-legend__item",
            content: [
              node("span", {
                document,
                className: ["stat-legend__swatch", seg.tone ? `stat-bar__seg--${seg.tone}` : ""].filter(Boolean),
              }),
              node("span", { document, text: String(seg.label) }),
              seg.valueText != null
                ? node("span", { document, className: "stat-legend__value", text: String(seg.valueText) })
                : null,
            ].filter(Boolean),
          })),
        })
      : null;
    return node("div", {
      document,
      className: ["stat-bar", options.compact ? "stat-row-viz" : "", ...classes(options.className)].filter(Boolean),
      attributes: options.attributes,
      content: [header, track, legend].filter(Boolean),
    });
  }

  const CODE_PY_KEYWORDS = new Set([
    "import", "from", "as", "def", "return", "while", "for", "in", "if",
    "elif", "else", "break", "continue", "not", "and", "or", "True", "False",
    "None", "try", "except", "with", "pass", "raise",
  ]);
  const CODE_PY_TOOLS = new Set([
    "file_read", "read_element", "replace_element", "get_outline",
    "find_in_document", "search_library", "read_library_context",
    "append_document", "insert_section", "insert_after", "insert_before",
    "delete_element", "edit_script", "cut_and_paste", "list_directory",
    "line_count", "search_files", "search_tools", "rename_document", "apply_design",
  ]);
  const CODE_PY_BUILTINS = new Set([
    "print", "len", "round", "str", "int", "float", "list", "dict", "set",
    "Decimal", "DictReader", "StringIO", "range", "enumerate",
  ]);

  function codeTokenNode(document, cls, text) {
    return cls ? node("span", { document, className: cls, text }) : document.createTextNode(text);
  }

  function tokenizePythonLine(document, line) {
    const nodes = [];
    let i = 0;
    const n = line.length;
    while (i < n) {
      const ch = line[i];
      if (ch === "#") {
        nodes.push(codeTokenNode(document, "code-tok--comment", line.slice(i)));
        break;
      }
      const isPrefixedStr = (ch === "f" || ch === "r" || ch === "b")
        && i + 1 < n && (line[i + 1] === '"' || line[i + 1] === "'");
      if (isPrefixedStr || ch === '"' || ch === "'") {
        const start = i;
        if (isPrefixedStr) i += 1;
        const quote = line[i];
        i += 1;
        while (i < n) {
          if (line[i] === "\\" && i + 1 < n) i += 2;
          else if (line[i] === quote) { i += 1; break; }
          else i += 1;
        }
        nodes.push(codeTokenNode(document, "code-tok--str", line.slice(start, i)));
        continue;
      }
      if (/[0-9]/.test(ch)) {
        const match = line.slice(i).match(/^[0-9]+(?:\.[0-9]+)?/);
        nodes.push(codeTokenNode(document, "code-tok--num", match[0]));
        i += match[0].length;
        continue;
      }
      if (/[A-Za-z_]/.test(ch)) {
        const match = line.slice(i).match(/^[A-Za-z_][A-Za-z0-9_]*/);
        const word = match[0];
        let cls = null;
        if (CODE_PY_KEYWORDS.has(word)) cls = "code-tok--kw";
        else if (CODE_PY_TOOLS.has(word)) cls = "code-tok--tool";
        else if (CODE_PY_BUILTINS.has(word)) cls = "code-tok--builtin";
        nodes.push(codeTokenNode(document, cls, word));
        i += word.length;
        continue;
      }
      if (/[()[\]{}:,.=+\-*/<>!]/.test(ch)) {
        nodes.push(codeTokenNode(document, "code-tok--punct", ch));
        i += 1;
        continue;
      }
      let end = i + 1;
      while (end < n && !/[#"'\dA-Za-z_()[\]{}:,.=+\-*/<>!]/.test(line[end])) end += 1;
      nodes.push(document.createTextNode(line.slice(i, end)));
      i = end;
    }
    return nodes;
  }

  function tokenizeJsonLine(document, line) {
    const nodes = [];
    let i = 0;
    const n = line.length;
    while (i < n) {
      const ch = line[i];
      if (ch === '"') {
        const start = i;
        i += 1;
        while (i < n) {
          if (line[i] === "\\" && i + 1 < n) i += 2;
          else if (line[i] === '"') { i += 1; break; }
          else i += 1;
        }
        const rest = line.slice(i).trimStart();
        const isKey = rest.startsWith(":");
        nodes.push(codeTokenNode(document, isKey ? "code-tok--key" : "code-tok--str", line.slice(start, i)));
        continue;
      }
      if (/[0-9-]/.test(ch)) {
        const match = line.slice(i).match(/^-?[0-9]+(?:\.[0-9]+)?/);
        if (match) {
          nodes.push(codeTokenNode(document, "code-tok--num", match[0]));
          i += match[0].length;
          continue;
        }
      }
      if (/[A-Za-z]/.test(ch)) {
        const match = line.slice(i).match(/^(?:true|false|null)\b/);
        if (match) {
          nodes.push(codeTokenNode(document, "code-tok--kw", match[0]));
          i += match[0].length;
          continue;
        }
      }
      if (/[{}[\]:,]/.test(ch)) {
        nodes.push(codeTokenNode(document, "code-tok--punct", ch));
        i += 1;
        continue;
      }
      nodes.push(document.createTextNode(ch));
      i += 1;
    }
    return nodes;
  }

  function codeBlock(options = {}) {
    const document = resolveDocument(options);
    const code = options.code == null ? "" : String(options.code);
    const language = options.language == null ? "plain" : String(options.language);
    if (!["python", "json", "plain"].includes(language)) throw new TypeError(`unsupported codeBlock language: ${language}`);
    const lineNumbers = options.lineNumbers !== false;
    const highlightLine = options.highlightLine == null ? null : Number(options.highlightLine);
    const lines = code.split("\n");
    const lineNodes = lines.map((lineText, idx) => {
      const lineNum = idx + 1;
      const tokens = language === "python"
        ? tokenizePythonLine(document, lineText)
        : language === "json"
          ? tokenizeJsonLine(document, lineText)
          : [document.createTextNode(lineText)];
      return node("div", {
        document,
        className: [
          "code-line",
          lineNumbers ? "" : "code-line--no-numbers",
          highlightLine === lineNum ? "code-line--error" : "",
        ].filter(Boolean),
        content: [
          lineNumbers
            ? node("span", { document, className: "code-line__num", text: String(lineNum), attributes: { "aria-hidden": "true" } })
            : null,
          node("span", { document, className: "code-line__text", content: tokens }),
        ].filter(Boolean),
      });
    });
    return node("div", {
      document,
      className: ["code-block", ...classes(options.className)].filter(Boolean),
      attributes: {
        ...(options.label ? { role: "region", "aria-label": String(options.label) } : {}),
        ...(options.attributes || {}),
      },
      content: node("pre", {
        document,
        className: "code-block__pre",
        content: lineNodes,
      }),
    });
  }

  function card(options = {}) {
    const element = node(options.tagName || "section", {
      document: resolveDocument(options),
      className: classes(options.className),
      attributes: options.attributes,
    });
    return composeCardContent(element, { ...options, document: resolveDocument(options), framed: options.framed !== false });
  }

  function listEmpty(options = {}) {
    const document = resolveDocument(options);
    const element = node(options.tagName || "div", {
      document,
      className: ["list-empty", ...classes(options.className)],
      attributes: { role: "status", ...(options.attributes || {}) },
    });
    return composeCardContent(element, {
      document,
      framed: false,
            title: options.title,
      headingLevel: options.headingLevel || 3,
      supporting: options.supporting !== undefined ? options.supporting : options.text,
      content: options.content,
      actions: options.actions,
    });
  }

  function listItem(options = {}) {
    const document = resolveDocument(options);
    if (!isNode(document, options.tile)) throw new TypeError("listItem tile must be a Node");
    if (options.leading != null && !isNode(document, options.leading)) throw new TypeError("listItem leading must be a Node");
    if (options.trailing != null && !isNode(document, options.trailing)) throw new TypeError("listItem trailing must be a Node");
    if (options.revealTrailing != null && typeof options.revealTrailing !== "boolean") throw new TypeError("listItem revealTrailing must be a boolean");
    if (options.revealTrailing && options.trailing == null) throw new TypeError("listItem revealTrailing requires trailing content");
    // REQ-PAP-229 / DET-PAP-202: preserve metadata beside contextual decisions.
    const trailingLayout = options.revealTrailingLayout ?? "replace-status";
    if (!["replace-status", "reserved"].includes(trailingLayout)) throw new TypeError("unsupported revealTrailingLayout");
    if (options.revealTrailingLayout != null && !options.revealTrailing) throw new TypeError("revealTrailingLayout requires revealTrailing");
    const dropTarget = options.dropTarget == null ? null : String(options.dropTarget).trim();
    if (options.dropTarget != null && !dropTarget) throw new TypeError("listItem dropTarget must be a non-empty identity");
    const actionRail = (side, content) => hasContent(content) ? node("div", {
      document,
      className: ["list-item__rail", `list-item__rail--${side}`],
      content,
      attributes: { "data-list-action-rail": side },
    }) : node("div", {
      document,
      className: ["list-item__rail", `list-item__rail--${side}`],
      attributes: { "data-list-action-rail": side, hidden: "" },
    });
    const handle = listReorderHandle(document, options.reorder, options.reorderLabel);
    const leading = options.leading == null ? null : node("div", {
      document,
      className: "list-item__leading",
      content: options.leading,
      attributes: { "aria-hidden": "true" },
    });
    const trailing = options.trailing == null ? null : node("div", {
      document,
      className: "list-item__trailing",
      content: options.trailing,
    });
    if (options.tile.classList && options.tile.classList.contains("list-tile")) {
      options.tile.classList.add("list-tile--in-item");
    }
    const hasEnabledInteraction = (value) => {
      if (value == null) return false;
      if (Array.isArray(value)) return value.some(hasEnabledInteraction);
      const tagName = String(value.tagName || "").toUpperCase();
      const nativeControl = ["BUTTON", "A", "INPUT", "SELECT", "TEXTAREA", "SUMMARY"].includes(tagName);
      const declaredAction = value.getAttribute && (value.getAttribute("data-dialog-action") != null || value.getAttribute("data-list-reorder-handle") != null);
      if ((nativeControl || declaredAction) && value.disabled !== true && value.getAttribute?.("aria-disabled") !== "true") return true;
      return Array.from(value.children || []).some(hasEnabledInteraction);
    };
    const actionable = Boolean(options.reorder)
      || hasEnabledInteraction(options.tile)
      || hasEnabledInteraction(options.leadingActions)
      || hasEnabledInteraction(options.trailingActions)
      || hasEnabledInteraction(options.trailing);
    const surface = node("div", {
      document,
      className: "list-item__surface",
      content: [leading, options.tile, trailing, handle].filter(Boolean),
      attributes: { "data-list-item-surface": "" },
    });
    const itemAttributes = {
      ...(options.attributes || {}),
      role: "listitem",
      "data-list-item-id": options.id == null ? null : String(options.id),
      "data-list-drop-target": dropTarget == null ? null : "",
      "data-list-drop-id": dropTarget,
    };
    if (options.depth != null) {
      const depth = Number(options.depth);
      if (!Number.isInteger(depth) || depth < 1) throw new TypeError("listItem depth must be an integer >= 1");
      itemAttributes["data-tree-depth"] = String(depth);
    }
    if (options.expanded != null) {
      if (typeof options.expanded !== "boolean") throw new TypeError("listItem expanded must be a boolean");
      itemAttributes["aria-expanded"] = options.expanded ? "true" : "false";
    }
    return node(options.tagName || "div", {
      document,
      className: ["list-item", actionable ? "list-item--actionable" : "", options.revealTrailing ? "list-item--reveal-trailing" : "", options.revealTrailing && trailingLayout === "reserved" ? "list-item--reserved-trailing" : "", ...classes(options.className)].filter(Boolean),
      content: [actionRail("leading", options.leadingActions), actionRail("trailing", options.trailingActions), surface],
      attributes: itemAttributes,
    });
  }

  function list(options = {}) {
    const document = resolveDocument(options);
    if (!Array.isArray(options.items)) throw new TypeError("items must be an array");
    if (options.embedded != null && typeof options.embedded !== "boolean") throw new TypeError("embedded must be a boolean");
    if (options.tree != null && typeof options.tree !== "boolean") throw new TypeError("list tree must be a boolean");
    for (const key of ["guides", "separators", "navigation"]) {
      if (options[key] != null && typeof options[key] !== "boolean") throw new TypeError("list " + key + " must be a boolean");
    }
    if (options.navigation && !options.tree) throw new TypeError("navigation list requires a tree");
    const items = options.items.length ? options.items : (options.empty == null ? [] : [isNode(document, options.empty) ? options.empty : listEmpty({ document, text: options.empty })]);
    return node(options.tagName || "div", {
      document,
      className: ["list", ...(options.embedded ? ["list--embedded"] : []), options.tree ? "list--tree" : "", options.navigation ? "list--navigation" : "", ...classes(options.className)].filter(Boolean),
      content: items,
      attributes: { role: "list", ...(options.attributes || {}), ...(options.guides === false ? {"data-tree-guides":"false"} : {}), ...(options.separators === false ? {"data-list-separators":"false"} : {}) },
    });
  }

  // A labelled collection section (DET-PAP-202, issue #517). The heading is a
  // sibling of the List, not a child: `list` admits only listItem and listEmpty
  // as direct children, and a heading among the rows is announced as one.
  function listSection(options = {}) {
    const document = resolveDocument(options);
    const label = options.label == null ? "" : String(options.label);
    if (!label.trim()) throw new TypeError("listSection label is required");
    const appearance = options.appearance == null ? "framed" : String(options.appearance);
    if (!["framed", "flush"].includes(appearance)) throw new TypeError("listSection appearance must be framed or flush");
    const countBadge = options.count == null ? null : badge({
      document,
      text: String(options.count),
      variant: "outline",
      attributes: options.countLabel == null ? undefined : { "aria-label": String(options.countLabel) },
    });
    const sectionHeading = heading(document, options.headingLevel == null ? 3 : options.headingLevel, [
      node("span", { document, className: "list-section__label", content: label }),
      countBadge,
    ].filter(Boolean), "list-section__heading");
    // The association is the label text rather than a generated identifier, so
    // nothing has to own id uniqueness and two renders of one model are equal.
    // The section supplies the containment, so its List is always embedded —
    // the heading reads inside the same frame as the rows without being a row.
    const collection = list({
      document,
      items: Array.isArray(options.items) ? options.items : [],
      empty: options.empty,
      embedded: true,
      tree: options.tree,
      navigation: options.tree ? true : undefined,
      guides: options.tree ? false : undefined,
      separators: options.tree ? false : undefined,
      className: options.listClassName,
      attributes: { "aria-label": label, ...(options.listAttributes || {}) },
    });
    const sectionActions = options.actions == null ? null : node("div", {
      document,
      className: "list-section__actions",
      content: options.actions,
    });
    return node("section", {
      document,
      className: ["list-section", appearance === "flush" ? "list-section--flush" : "", ...classes(options.className)].filter(Boolean),
      content: [sectionHeading, collection, sectionActions].filter(Boolean),
      attributes: options.attributes,
    });
  }

  function listTile(options = {}) {
    const document = resolveDocument(options);
    // REQ-PAP-210 / DET-PAP-190: informational copy changes explanation
    // eligibility without inventing activation or adopting invalid slots.
    if (options.infoTooltip != null && (typeof options.infoTooltip !== "string" || !options.infoTooltip.trim())) {
      throw new TypeError("listTile infoTooltip must be a nonblank string");
    }
    if (options.leading != null) throw new TypeError("listTile leading belongs to listItem");
    const interactive = Boolean(options.onClick || options.href || options.interactive);
    const composite = Boolean(options.composite);
    const tagName = options.tagName || (options.href ? "a" : interactive && !composite ? "button" : "div");
    const attributes = { ...(options.attributes || {}) };
    if (options.infoTooltip != null) {
      attributes["data-info-tooltip"] = options.infoTooltip;
      const tag = String(tagName).toLowerCase(), nativeFocus = ["button", "input", "textarea", "select"].includes(tag) || tag === "a" && Boolean(options.href || attributes.href);
      if (attributes.tabindex == null && !nativeFocus) attributes.tabindex = "0";
    }
    if (tagName === "button") attributes.type = options.type || "button";
    if (options.href) attributes.href = options.href;
    const title = options.titleNode || (options.title == null ? null : node(options.titleTag || "strong", { document, content: options.title }));
    if (title != null && !isNode(document, title)) throw new TypeError("listTile titleNode must be a Node");
    if (options.create != null && !isNode(document, options.create)) throw new TypeError("listTile create must be a Node");
    const statusOptions = options.status == null ? [] : (Array.isArray(options.status) ? options.status : [options.status]);
    const statuses = statusOptions.map((status) => (isNode(document, status) ? status : badge({ document, ...status })));
    const origin = options.origin == null ? null : node("span", { document, className: "list-tile-origin", content: options.origin });
    const detail = options.detail == null ? null : node("small", {
      document,
      content: options.detail,
      attributes: options.detailAttributes,
    });
    const size = options.size == null ? null : node("small", { document, className: "list-tile-size", content: options.size });
    const signature = options.signature == null ? null : node("small", { document, className: "list-tile-signature", content: options.signature });
    const actions = options.actions == null ? [] : (Array.isArray(options.actions) ? options.actions : [options.actions]);
    const element = node(tagName, {
      document,
      className: [
        options.documentRow ? "doc-row" : "list-tile",
        interactive && !options.documentRow ? "list-tile--interactive" : "",
        composite ? "list-tile--composite" : "",
        actions.length ? "list-tile--with-actions" : "",
        options.create ? "list-tile--with-create" : "",
        options.stacked ? "list-tile--stacked" : "",
        options.setting ? "list-tile--setting" : "",
        options.active ? "active" : "",
        options.archived ? "archived" : "",
        ...classes(options.className),
      ].filter(Boolean),
      attributes,
    });
    composeCardContent(element, {
      document,
      framed: false,
      titleNode: title,
      badges: statuses,
      control: options.control,
      supporting: [
        ...(Array.isArray(options.supporting) ? options.supporting : [options.supporting]),
        origin, size, detail, signature,
      ].filter(Boolean),
      content: options.content,
      actions,
    });
    if (options.create != null && title) {
      const heading = node("span", { document, className: "list-tile__heading" });
      title.replaceWith(heading);
      heading.append(title, options.create);
    }
    element.disabled = Boolean(options.disabled);
    if (options.onClick) {
      element.addEventListener("click", (event) => {
        if (event.target && typeof event.target.closest === "function"
          && event.target.closest(".card__actions, .inline-name-edit")) return;
        options.onClick(event);
      });
    }
    return element;
  }

  function actionGroup(options = {}) {
    const document = resolveDocument(options);
    // REQ-PAP-357 / DET-PAP-350: compact camera toolbars retain one icon row.
    const layout = options.layout ?? "flow";
    if (!["flow", "toolbar", "context"].includes(layout)) throw new TypeError("unsupported Action Group layout");
    // Issue #1147: a flow group may start at the leading edge (navigation such as Back).
    if (options.align != null && (options.align !== "start" || layout !== "flow")) throw new TypeError("Action Group align is only 'start' on a flow group");
    if (layout === "toolbar" && (!Array.isArray(options.actions) || options.actions.some(action => action?.tagName !== "BUTTON" || !action.classList.contains("icon-btn") || action.parentNode))) throw new TypeError("toolbar requires unowned canonical Icon buttons");
    if (layout === "context" && (!Array.isArray(options.actions) || options.actions.some(action => action?.parentNode || !(action?.tagName === "BUTTON" && action.classList.contains("icon-btn") || action?.tagName === "SPAN" && action.classList.contains("folder-create"))))) throw new TypeError("context requires unowned canonical Icon buttons or Folder Create");
    return node(options.tagName || "div", {
      document,
      className: ["dialog-actions", ...(layout !== "flow" ? ["dialog-actions--" + layout] : []), ...(options.align === "start" ? ["dialog-actions--start"] : []), ...classes(options.className)],
      content: options.actions || [],
      attributes: options.attributes,
    });
  }

  function heading(document, level, content, className, id) {
    const normalized = level || 2;
    if (!Number.isInteger(normalized) || normalized < 1 || normalized > 6) throw new TypeError("headingLevel must be 1 through 6");
    return node(`h${normalized}`, { document, id, className, content });
  }

  function dialogHierarchy(document, items) {
    if (!Array.isArray(items) || items.length === 0) throw new TypeError("dialog navigationItems must contain at least one item");
    if (items.length > 16) throw new TypeError("dialog navigationItems may contain at most 16 items");
    const allowedKeys = new Set(["label", "current", "onClick"]);
    const normalized = items.map((item) => {
      if (!item || typeof item !== "object" || Array.isArray(item)) throw new TypeError("dialog navigationItems must contain objects");
      const unknown = Object.keys(item).find((key) => !allowedKeys.has(key));
      if (unknown) throw new TypeError(`unsupported dialog navigation item option: ${unknown}`);
      const label = item.label == null ? "" : String(item.label).trim();
      if (!label) throw new TypeError("dialog navigation item label is required");
      if (item.current != null && typeof item.current !== "boolean") throw new TypeError("dialog navigation item current must be boolean");
      if (item.onClick != null && typeof item.onClick !== "function") throw new TypeError("dialog navigation item onClick must be a function");
      return { label, current: item.current === true, onClick: item.onClick };
    });
    if (normalized.filter((item) => item.current).length !== 1) throw new TypeError("dialog navigationItems require exactly one current item");
    return node("ol", {
      document,
      className: "dialog-navigation-list",
      content: normalized.map((item) => {
        const content = item.current
          ? node("span", { document, className: "dialog-navigation-current", text: item.label, attributes: { "aria-current": "page" } })
          : node("button", { document, className: "dialog-navigation-action", text: item.label, attributes: { type: "button" }, on: item.onClick == null ? null : { click: item.onClick } });
        return node("li", { document, className: "dialog-navigation-item", content });
      }),
    });
  }

  function dialogTitlebar(options = {}) {
    const document = resolveDocument(options);
    if (options.title == null) throw new TypeError("dialog title is required");
    if (options.navigation != null && options.navigationItems != null) throw new TypeError("dialogTitlebar accepts navigation or navigationItems, not both");
    const copy = node("div", {
      document,
      className: "dialog-titlebar-copy",
      content: [
        options.eyebrow == null ? null : node("span", { document, className: "eyebrow", content: options.eyebrow }),
        heading(document, options.headingLevel || 2, options.title, "dialog-title", options.titleId),
        options.caption == null ? null : node("p", { document, className: "caption", content: options.caption }),
      ].filter(Boolean),
    });
    const trailing = options.trailing || (options.close === false ? null : iconButton({
      document,
      className: "dialog-close",
      label: options.closeLabel || "Close",
      onClick: options.onClose,
    }));
    const navigationContent = options.navigationItems == null ? options.navigation : dialogHierarchy(document, options.navigationItems);
    const navigation = navigationContent == null ? null : node("nav", {
      document,
      className: options.navigationItems == null ? "dialog-titlebar-navigation" : "dialog-titlebar-navigation dialog-titlebar-navigation--crumbs",
      content: navigationContent,
      attributes: { "aria-label": options.navigationLabel || "Dialog hierarchy" },
    });
    const feedbackClip = node("div", { document, className: "dialog-titlebar-feedback__clip" });
    const feedbackViewport = node("div", {
      document,
      className: "dialog-titlebar-feedback",
      content: feedbackClip,
      attributes: { "data-open": "false" },
    });
    feedbackViewport.dataset.open = "false";
    const element = node("header", {
      document,
      className: ["dialog-titlebar", ...classes(options.className)],
      content: [copy, trailing, navigation, feedbackViewport].filter(Boolean),
    });
    if (options.feedback != null) dialogTitlebar.configure(element, { feedback: options.feedback });
    return element;
  }

  dialogTitlebar.configure = function configureDialogTitlebar(element, options = {}) {
    if (!element || element.tagName !== "HEADER" || !element.classList.contains("dialog-titlebar")) {
      throw new TypeError("dialogTitlebar element is required");
    }
    if (!Object.prototype.hasOwnProperty.call(options, "feedback")) return element;
    const document = element.ownerDocument;
    const viewport = Array.from(element.children || [])
      .find((child) => child.classList.contains("dialog-titlebar-feedback"));
    const clip = viewport && Array.from(viewport.children || [])
      .find((child) => child.classList.contains("dialog-titlebar-feedback__clip"));
    if (!viewport || !clip) throw new TypeError("dialogTitlebar feedback viewport is required");
    let feedback = null;
    if (options.feedback != null) {
      if (isNode(document, options.feedback)) {
        if (!options.feedback.classList.contains("snackbar")) throw new TypeError("dialogTitlebar feedback must be a Signal Snackbar");
        feedback = options.feedback;
      } else if (typeof options.feedback === "object" && !Array.isArray(options.feedback)) {
        feedback = snackbar({ document, ...options.feedback });
      } else {
        throw new TypeError("dialogTitlebar feedback must be Snackbar options, a Signal Snackbar, or absent");
      }
    }
    clip.replaceChildren(...(feedback ? [feedback] : []));
    const open = Boolean(feedback);
    viewport.setAttribute("data-open", String(open));
    viewport.dataset.open = String(open);
    return element;
  };

  function dialogBody(options = {}) {
    // Issue #1143: "sections" spaces a sequence of titled groups apart.
    if (options.rhythm != null && !["related", "sections"].includes(options.rhythm)) throw new TypeError("dialogBody rhythm must be related or sections");
    return node(options.tagName || "div", { document: resolveDocument(options), className: ["dialog-body", options.inset ? "dialog-body--inset" : "", options.rhythm === "sections" ? "dialog-body--sections" : "", ...classes(options.className)].filter(Boolean), content: options.content, attributes: options.attributes });
  }

  function dialogToolbar(options = {}) {
    const document = resolveDocument(options);
    if (!hasContent(options.content)) throw new TypeError("dialogToolbar content is required");
    return node(options.tagName || "div", {
      document,
      className: ["dialog-toolbar", ...classes(options.className)],
      content: options.content,
      attributes: options.attributes,
    });
  }

  function dialogConfirmation(options = {}) {
    return node(options.tagName || "p", { document: resolveDocument(options), className: ["dialog-confirmation", ...classes(options.className)], content: options.content !== undefined ? options.content : options.text, attributes: options.attributes });
  }

  function dialogShell(options = {}) {
    const document = resolveDocument(options);
    const titlebar = options.titlebar || (options.title == null ? null : dialogTitlebar({ document, eyebrow: options.eyebrow, title: options.title, titleId: options.titleId, headingLevel: options.headingLevel, close: options.close, closeLabel: options.closeLabel, onClose: options.onClose, navigation: options.navigation, navigationItems: options.navigationItems, navigationLabel: options.navigationLabel, feedback: options.feedback }));
    if (!titlebar) throw new TypeError("dialogShell titlebar or title is required");
    if (options.titlebar && Object.prototype.hasOwnProperty.call(options, "feedback")) {
      dialogTitlebar.configure(titlebar, { feedback: options.feedback });
    }
    const body = options.body == null ? null : (isNode(document, options.body) && options.body.classList.contains("dialog-body") ? options.body : dialogBody({ document, content: options.body }));
    const actions = options.actions == null ? null : (isNode(document, options.actions) ? options.actions : actionGroup({ document, actions: options.actions }));
    const scrollBody = node("div", {
      document,
      className: "dialog-scroll-body",
      content: [body, ...contentItems(options.content), actions].filter(Boolean),
    });
    const attributes = { ...(options.attributes || {}) };
    if (options.titleId) attributes["aria-labelledby"] = options.titleId;
    return node(options.tagName || "dialog", { document, id: options.id, className: ["dialog", options.narrow ? "dialog--narrow" : "", "dialog-stack", "dialog--managed-scroll", ...classes(options.className)].filter(Boolean), content: [titlebar, scrollBody], attributes });
  }

  function dialogSplitView(options = {}) {
    const document = resolveDocument(options);
    if (options.detailTransition != null && !["forward", "back"].includes(options.detailTransition)) {
      throw new TypeError("dialogSplitView detailTransition must be forward or back");
    }
    const sectionLabel = (label, trailing, className) => {
      if (label == null && trailing == null) return null;
      return node("div", {
        document,
        className: ["dialog-split-view__heading", className],
        content: [
          label == null ? null : node("h3", { document, content: label }),
          trailing,
        ].filter(Boolean),
      });
    };
    const navigation = node("section", {
      document,
      className: "dialog-split-view__navigation",
      content: [
        sectionLabel(options.navigationLabel, options.navigationTrailing, "dialog-split-view__navigation-heading"),
        node("div", { document, className: "dialog-split-view__navigation-content", content: options.navigationContent }),
      ].filter(Boolean),
      attributes: options.navigationAttributes,
    });
    const main = node("section", {
      document,
      className: "dialog-split-view__main",
      content: [
        sectionLabel(options.detailLabel, options.detailTrailing, "dialog-split-view__detail-heading"),
        node("div", { document, className: "dialog-split-view__content", content: options.detailContent }),
      ].filter(Boolean),
      attributes: options.detailAttributes,
    });
    const settings = options.settingsContent == null ? null : node("section", {
      document,
      className: "dialog-split-view__settings",
      content: [
        sectionLabel(options.settingsLabel, options.settingsTrailing, "dialog-split-view__settings-heading"),
        node("div", { document, className: "dialog-split-view__settings-content", content: options.settingsContent }),
      ].filter(Boolean),
      attributes: options.settingsAttributes,
    });
    const detailFlow = node("div", {
      document,
      className: "dialog-split-view__detail-flow",
      content: [main, settings].filter(Boolean),
    });
    const detail = node("div", {
      document,
      className: options.toolbar == null ? "dialog-split-view__detail" : ["dialog-split-view__detail", "dialog-split-view__detail--with-toolbar"],
      content: [
        options.toolbar == null ? null : node("div", { document, className: "dialog-split-view__toolbar", content: options.toolbar }),
        detailFlow,
        options.detailActions == null ? null : node("div", {
          document,
          className: "dialog-split-view__actions",
          content: isNode(document, options.detailActions)
            ? options.detailActions
            : actionGroup({ document, actions: options.detailActions }),
        }),
      ].filter(Boolean),
      attributes: options.detailTransition == null ? null : { "data-route-transition": options.detailTransition },
    });
    return node(options.tagName || "div", {
      document,
      className: ["dialog-split-view", ...classes(options.className)],
      content: [navigation, detail],
      attributes: options.attributes,
    });
  }

  function switchControl(options = {}, legacyChecked = false, legacyEnabled = true, legacyAction = null, legacyHideLabel = false) {
    if (typeof options === "string" || typeof options === "number") {
      options = {
        label: options,
        checked: legacyChecked,
        disabled: !legacyEnabled,
        onChange: legacyAction,
        labelClassName: legacyHideLabel ? "caption visually-hidden" : "caption",
      };
    }
    const document = resolveDocument(options);
    if (options.label == null) throw new TypeError("switch label is required");
    const labelText = node("span", { document, className: options.labelClassName || "caption", content: options.label });
    const input = node("input", {
      document,
      className: "switch",
      attributes: { type: "checkbox", "aria-label": options.accessibleName || options.label, ...(options.attributes || {}) },
    });
    let committed = Boolean(options.checked);
    const declaredDisabled = Boolean(options.disabled);
    input.checked = committed;
    input.disabled = declaredDisabled;
    if (options.onChange) {
      input.addEventListener("change", async (event) => {
        const requested = Boolean(input.checked);
        input.disabled = true;
        try {
          await options.onChange(requested, event);
          committed = requested;
        } catch (error) {
          input.checked = committed;
          if (options.onError) options.onError(error);
        } finally {
          input.disabled = declaredDisabled;
        }
      });
    }
    return node("label", { document, className: ["control", ...classes(options.className)], content: [labelText, input] });
  }

  function normalizeColorHex(raw) {
    const s = String(raw == null ? "" : raw).trim();
    const hex = s.startsWith("#") ? s.slice(1) : s;
    if (/^[0-9a-f]{6}$/i.test(hex)) return "#" + hex.toLowerCase();
    if (/^[0-9a-f]{3}$/i.test(hex)) return ("#" + hex[0] + hex[0] + hex[1] + hex[1] + hex[2] + hex[2]).toLowerCase();
    return null;
  }

  function hexToHsv(hex) {
    const clean = normalizeColorHex(hex) || "#000000";
    const r = parseInt(clean.slice(1, 3), 16) / 255;
    const g = parseInt(clean.slice(3, 5), 16) / 255;
    const b = parseInt(clean.slice(5, 7), 16) / 255;
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const d = max - min;
    let h = 0;
    if (d > 0) {
      if (max === r) h = 60 * (((g - b) / d) % 6);
      else if (max === g) h = 60 * ((b - r) / d + 2);
      else h = 60 * ((r - g) / d + 4);
    }
    if (h < 0) h += 360;
    const s = max === 0 ? 0 : d / max;
    return { h, s, v: max };
  }

  function hsvToHex(h, s, v) {
    const hue = ((Number(h) % 360) + 360) % 360;
    const sat = Math.max(0, Math.min(1, Number(s)));
    const val = Math.max(0, Math.min(1, Number(v)));
    const c = val * sat;
    const x = c * (1 - Math.abs(((hue / 60) % 2) - 1));
    const m = val - c;
    let r = 0;
    let g = 0;
    let b = 0;
    if (hue < 60) { r = c; g = x; }
    else if (hue < 120) { r = x; g = c; }
    else if (hue < 180) { g = c; b = x; }
    else if (hue < 240) { g = x; b = c; }
    else if (hue < 300) { r = x; b = c; }
    else { r = c; b = x; }
    const ch = (n) => Math.round((n + m) * 255).toString(16).padStart(2, "0");
    return "#" + ch(r) + ch(g) + ch(b);
  }

  // Canonical interactive color picker: swatch trigger opening a floating HSV +
  // hex popover cleanly in top-layer above Settings modal dialogs (issue #2394).
  const openColorPickers = new WeakMap();

  function colorPicker(options = {}) {
    const document = resolveDocument(options);
    if (!options.label) throw new TypeError("color picker label is required");
    const labelText = String(options.label);
    let currentHex = normalizeColorHex(options.value) || "#165fa8";
    let hsv = hexToHsv(currentHex);
    const disabled = Boolean(options.disabled);

    const swatch = node("span", { document, className: "color-picker__swatch" });
    swatch.style.backgroundColor = currentHex;
    const hexLabel = node("span", { document, className: "color-picker__hex", text: currentHex.toUpperCase() });
    const meta = node("span", {
      document,
      className: "color-picker__meta",
      content: [
        node("span", { document, className: "color-picker__label", text: labelText }),
        hexLabel,
      ],
    });
    const caret = materialIcon({ document, symbol: "arrow_drop_down", size: 18 });
    const triggerAttributes = {
      type: "button",
      "aria-haspopup": "dialog",
      "aria-expanded": "false",
      "aria-label": `${labelText}: ${currentHex.toUpperCase()}`,
      ...(options.id ? { id: options.id } : {}),
      ...(options.triggerAttributes || {}),
    };
    const trigger = node("button", {
      document,
      className: "color-picker__trigger",
      content: [swatch, meta, caret],
      attributes: triggerAttributes,
    });
    trigger.disabled = disabled;

    const svThumb = node("span", { document, className: "color-picker__sv-thumb" });
    const svPad = node("div", {
      document,
      className: "color-picker__sv",
      content: [svThumb],
      attributes: {
        tabindex: disabled ? "-1" : "0",
        role: "slider",
        "aria-label": `${labelText} saturation and brightness`,
      },
    });
    const hueThumb = node("span", { document, className: "color-picker__hue-thumb" });
    const hueSlider = node("div", {
      document,
      className: "color-picker__hue",
      content: [hueThumb],
      attributes: {
        tabindex: disabled ? "-1" : "0",
        role: "slider",
        "aria-label": `${labelText} hue`,
        "aria-valuemin": "0",
        "aria-valuemax": "360",
        "aria-valuenow": String(Math.round(hsv.h)),
      },
    });
    const hexInput = field({
      document,
      label: `${labelText} hex`,
      value: currentHex.toUpperCase(),
      disabled,
      className: "color-picker__hex-input",
      attributes: {
        maxlength: "7",
        spellcheck: "false",
        autocomplete: "off",
        "aria-label": `${labelText} hex color`,
      },
    });
    const popover = floatingPanel({
      document,
      presentation: "standard",
      role: "dialog",
      className: "color-picker__popover",
      attributes: { "aria-label": labelText },
      content: [
        svPad,
        hueSlider,
        node("div", { document, className: "color-picker__hex-row", content: [hexInput] }),
      ],
    });
    popover.hidden = true;

    const wrapper = node("div", {
      document,
      className: ["color-picker", ...classes(options.className)],
      content: [trigger, popover],
      attributes: {
        "data-signal-owner": "colorPicker",
        ...(options.attributes || {}),
      },
    });

    const overlay = floatingOverlay(trigger, popover, { placement: options.placement || "down", align: options.align || "start" });

    function syncVisuals(updateInput = true) {
      const hueColor = hsvToHex(hsv.h, 1, 1);
      svPad.style.backgroundColor = hueColor;
      swatch.style.backgroundColor = currentHex;
      svThumb.style.backgroundColor = currentHex;
      svThumb.style.left = `${(hsv.s * 100).toFixed(1)}%`;
      svThumb.style.top = `${((1 - hsv.v) * 100).toFixed(1)}%`;
      hueThumb.style.left = `${((hsv.h / 360) * 100).toFixed(1)}%`;
      hueThumb.style.backgroundColor = hueColor;
      hueSlider.setAttribute("aria-valuenow", String(Math.round(hsv.h)));
      hexLabel.textContent = currentHex.toUpperCase();
      trigger.setAttribute("aria-label", `${labelText}: ${currentHex.toUpperCase()}`);
      if (updateInput && hexInput.value !== currentHex.toUpperCase()) {
        hexInput.value = currentHex.toUpperCase();
      }
    }

    function commitHex(nextHex, emit = true, updateInput = true) {
      const normalized = normalizeColorHex(nextHex);
      if (!normalized) return;
      currentHex = normalized;
      hsv = hexToHsv(currentHex);
      syncVisuals(updateInput);
      if (emit && typeof options.onChange === "function") options.onChange(currentHex);
    }

    function commitHsv(nextH, nextS, nextV, emit = true) {
      hsv = {
        h: ((Number(nextH) % 360) + 360) % 360,
        s: Math.max(0, Math.min(1, Number(nextS))),
        v: Math.max(0, Math.min(1, Number(nextV))),
      };
      currentHex = hsvToHex(hsv.h, hsv.s, hsv.v);
      syncVisuals(true);
      if (emit && typeof options.onChange === "function") options.onChange(currentHex);
    }

    function outsidePointer(event) {
      if (!wrapper.contains(event.target) && !popover.contains(event.target)) close(false);
    }

    function close(focusTrigger = false) {
      if (popover.hidden) return;
      overlay.hide();
      trigger.setAttribute("aria-expanded", "false");
      document.removeEventListener("pointerdown", outsidePointer, true);
      if (openColorPickers.get(document)?.wrapper === wrapper) openColorPickers.delete(document);
      if (focusTrigger && !trigger.disabled && typeof trigger.focus === "function") trigger.focus();
    }

    function open() {
      if (trigger.disabled) return;
      const previous = openColorPickers.get(document);
      if (previous && previous.wrapper !== wrapper) previous.close(false);
      overlay.show();
      trigger.setAttribute("aria-expanded", "true");
      openColorPickers.set(document, { wrapper, close });
      document.addEventListener("pointerdown", outsidePointer, true);
    }

    function bindTrack(target, applyPoint) {
      let dragging = false;
      function updateFromEvent(event) {
        if (typeof target.getBoundingClientRect !== "function") return;
        const rect = target.getBoundingClientRect();
        if (!rect || rect.width <= 0 || rect.height <= 0) return;
        const x = Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width));
        const y = Math.max(0, Math.min(1, (event.clientY - rect.top) / rect.height));
        applyPoint(x, y);
      }
      target.addEventListener("pointerdown", (event) => {
        if (trigger.disabled) return;
        dragging = true;
        if (typeof target.setPointerCapture === "function" && event.pointerId != null) {
          try { target.setPointerCapture(event.pointerId); } catch (_) {}
        }
        if (typeof target.focus === "function") target.focus();
        updateFromEvent(event);
      });
      target.addEventListener("pointermove", (event) => {
        if (dragging) updateFromEvent(event);
      });
      target.addEventListener("pointerup", () => { dragging = false; });
      target.addEventListener("pointercancel", () => { dragging = false; });
    }

    bindTrack(svPad, (x, y) => commitHsv(hsv.h, x, 1 - y, true));
    bindTrack(hueSlider, (x) => commitHsv(x * 360, hsv.s, hsv.v, true));

    svPad.addEventListener("keydown", (event) => {
      const step = event.shiftKey ? 0.1 : 0.03;
      if (event.key === "ArrowLeft") { event.preventDefault(); commitHsv(hsv.h, hsv.s - step, hsv.v, true); }
      else if (event.key === "ArrowRight") { event.preventDefault(); commitHsv(hsv.h, hsv.s + step, hsv.v, true); }
      else if (event.key === "ArrowUp") { event.preventDefault(); commitHsv(hsv.h, hsv.s, hsv.v + step, true); }
      else if (event.key === "ArrowDown") { event.preventDefault(); commitHsv(hsv.h, hsv.s, hsv.v - step, true); }
      else if (event.key === "Escape") { event.preventDefault(); close(true); }
    });

    hueSlider.addEventListener("keydown", (event) => {
      const step = event.shiftKey ? 18 : 6;
      if (event.key === "ArrowLeft" || event.key === "ArrowDown") {
        event.preventDefault();
        commitHsv((hsv.h - step + 360) % 360, hsv.s, hsv.v, true);
      } else if (event.key === "ArrowRight" || event.key === "ArrowUp") {
        event.preventDefault();
        commitHsv((hsv.h + step) % 360, hsv.s, hsv.v, true);
      } else if (event.key === "Escape") {
        event.preventDefault();
        close(true);
      }
    });

    hexInput.addEventListener("input", () => {
      const parsed = normalizeColorHex(hexInput.value);
      if (parsed) commitHex(parsed, true, false);
    });
    hexInput.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        close(true);
      } else if (event.key === "Enter") {
        const parsed = normalizeColorHex(hexInput.value);
        if (parsed) commitHex(parsed, true, true);
        close(true);
      }
    });

    trigger.addEventListener("click", () => {
      if (popover.hidden) open();
      else close(true);
    });
    wrapper.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && !popover.hidden) {
        event.preventDefault();
        close(true);
      }
    });

    wrapper.setColor = (nextHex) => commitHex(nextHex, false, true);
    wrapper.getColor = () => currentHex;
    wrapper.openPicker = open;
    wrapper.closePicker = close;
    syncVisuals(true);
    return wrapper;
  }

  function listReorderHandle(document, reorder, reorderLabel) {
    if (!reorder) return null;
    const label = typeof reorder === "object" ? reorder.label : reorderLabel;
    return iconButton({
      document,
      symbol: "drag_handle",
      label,
      className: "list-item__reorder",
      attributes: { "data-list-reorder-handle": "", title: label },
    });
  }

  function disclosure(options = {}, ...legacyContent) {
    if (typeof options === "string" || typeof options === "number") options = { summary: options, content: legacyContent };
    const document = resolveDocument(options);
    const summaryCopy = node("span", { document, className: "dialog-disclosure__summary-copy", content: options.summary });
    const summaryTrailing = options.summaryTrailing != null
      ? node("span", {
        document,
        className: "dialog-disclosure__summary-trailing",
        content: options.summaryTrailing,
      })
      : null;
    const summary = node("summary", { document, className: options.summaryClassName, content: [summaryCopy, summaryTrailing].filter(Boolean) });
    const body = options.bodyNode || node("div", { document });
    if (!isNode(document, body) || body.tagName.toLowerCase() !== "div") throw new TypeError("disclosure bodyNode must be a div Node");
    body.classList.add("dialog-disclosure-body");
    classes(options.bodyClassName).forEach((name) => body.classList.add(name));
    appendContent(body, options.content, document);
    const details = node("details", {
      document,
      className: ["dialog-disclosure", ...classes(options.className)],
      content: [summary, body],
      attributes: options.attributes,
    });
    details.open = Boolean(options.open);
    return details;
  }

  // DET-PAP-282 / DET-PAP-360 (issue #1185): the current-document identity
  // only. Switching and closing belong to My current work in the Library.
  const workspaceSwitchers = new WeakMap();
  function workspaceSwitcher(options = {}) {
    const document = resolveDocument(options);
    let data = options;
    const surface = node('div', { document, className: 'workspace-switcher' });
    const identity = node('div', { document, className: 'workspace-switcher__identity' });
    const nameMount = node('div', { document, className: 'workspace-switcher__name' });
    const versionMount = node('div', { document, className: 'workspace-switcher__version' });
    identity.append(nameMount, versionMount);
    surface.append(identity);
    const labels = () => ({ saving: 'Saving…', ...(data.labels || {}) });
    function configure(next) {
      data = { ...data, ...next };
      const copy = labels(), current = (data.entries || []).find(entry => entry.documentId === data.activeDocumentId);
      const key = current ? JSON.stringify([current.documentId, current.title, Boolean(current.readOnly)]) : '';
      if (nameMount.dataset.identity !== key && !nameMount.querySelector('.inline-name-edit')) {
        nameMount.dataset.identity = key;
        nameMount.replaceChildren();
        if (current) {
          nameMount.append(editableLabel({ document, text: current.title, typography: 'lead', readOnly: Boolean(current.readOnly),
            attributes: { tabindex: '0' },
            ...(current.renameTooltip == null ? {} : { tooltip: current.renameTooltip }),
            onEdited: !current.readOnly && data.onRename ? value => data.onRename(current.documentId, value) : undefined,
            commitLabels: { busyLabel: copy.saving },
            onFinish: () => configure(data),
          }));
        }
      }
      versionMount.replaceChildren();
      if (current && current.version && current.version.text) versionMount.append(badge({ document, ...current.version }));
    }
    workspaceSwitchers.set(surface, configure);
    configure(options);
    return surface;
  }
  workspaceSwitcher.configure = (surface, data) => {
    const configure = workspaceSwitchers.get(surface);
    if (!configure) throw new TypeError('unknown workspace switcher');
    configure(data); return surface;
  };

  // REQ-PAP-367 / DET-PAP-361 (issue #1191): the workspace rail. Icon-only
  // entries in two groups; each entry's name is its accessible name and tooltip,
  // and a label beside it is shown only in the compact drawer.
  const navigationRails = new WeakMap();
  function navigationRailItems(items) {
    if (!Array.isArray(items)) throw new TypeError("navigationRail items must be an array");
    const ids = new Set();
    let current = 0;
    for (const item of items) {
      if (!item || typeof item.id !== "string" || !item.id) throw new TypeError("navigationRail item id is required");
      if (ids.has(item.id)) throw new TypeError(`duplicate navigationRail item: ${item.id}`);
      ids.add(item.id);
      if (!ICON_PATHS[item.symbol]) throw new TypeError(`unsupported navigationRail symbol: ${item.symbol}`);
      if (typeof item.label !== "string" || !item.label.trim()) throw new TypeError("navigationRail item label is required");
      if (!["primary", "secondary"].includes(item.group)) throw new TypeError("navigationRail item group must be primary or secondary");
      if (item.current) current += 1;
    }
    if (current > 1) throw new TypeError("navigationRail has more than one current item");
    return items;
  }
  function navigationRail(options = {}) {
    const document = resolveDocument(options);
    if (typeof options.label !== "string" || !options.label.trim()) throw new TypeError("navigationRail label is required");
    // REQ-PAP-367 / DET-PAP-361 (issue #1409): the rail carries no mark; its
    // top belongs to the window's own buttons in the macOS host.
    if ("brandSrc" in options || "brandLabel" in options) throw new TypeError("navigationRail has no brand mark");
    const primary = node("div", { document, className: "nav-rail__group", attributes: { role: "group" } });
    const secondary = node("div", { document, className: "nav-rail__group", attributes: { role: "group" } });
    const rail = node("nav", { document, id: "workspace-rail", className: "nav-rail", attributes: { "aria-label": options.label }, content: [
      primary,
      node("div", { document, className: "nav-rail__spacer" }),
      secondary,
    ] });
    let onSelect = options.onSelect;
    const renderedEntries = new Map();
    function itemKey(item) {
      return JSON.stringify([
        item.id,
        item.symbol,
        item.label,
        item.group,
        item.controlId || `rail-${item.id}`,
        Boolean(item.disabled),
        item.disabled ? (item.disabledTooltip ?? null) : null,
        Boolean(item.current),
        item.badge || null,
      ]);
    }
    function reconcileGroup(container, desiredNodes) {
      const keep = new Set(desiredNodes);
      for (const child of Array.from(container.children)) {
        if (!keep.has(child)) child.remove();
      }
      desiredNodes.forEach((child, index) => {
        const existing = container.children[index] || null;
        if (existing !== child) container.insertBefore(child, existing);
      });
    }
    function entry(item) {
      const activate = (event) => { if (!item.disabled && !item.current && typeof onSelect === "function") onSelect(item.id, event); };
      const control = iconButton({ document, symbol: item.symbol, label: item.label, tooltip: true, variant: "quiet",
        disabled: Boolean(item.disabled), disabledTooltip: item.disabled ? item.disabledTooltip : undefined,
        badge: item.badge || undefined,
        attributes: { id: item.controlId || `rail-${item.id}`, "data-rail-item": item.id, "aria-current": item.current ? "page" : null, "data-signal-owner": "iconButton" },
        onClick: activate });
      const label = node("span", { document, className: "nav-rail__label", text: item.label, attributes: { "aria-hidden": "true" } });
      label.addEventListener("click", activate);
      return node("div", { document, className: "nav-rail__entry", content: [control, label] });
    }
    function render(items) {
      const active = document.activeElement && rail.contains(document.activeElement) ? document.activeElement.getAttribute("data-rail-item") : null;
      const visible = navigationRailItems(items).filter((item) => item.visible !== false);
      const nextEntries = new Map();
      const primaryNodes = [];
      const secondaryNodes = [];
      for (const item of visible) {
        const key = itemKey(item);
        const existing = renderedEntries.get(item.id);
        const entryNode = existing && existing.key === key ? existing.node : entry(item);
        nextEntries.set(item.id, { node: entryNode, key });
        if (item.group === "primary") primaryNodes.push(entryNode);
        else secondaryNodes.push(entryNode);
      }
      renderedEntries.clear();
      for (const [id, record] of nextEntries) renderedEntries.set(id, record);
      reconcileGroup(primary, primaryNodes);
      reconcileGroup(secondary, secondaryNodes);
      const successor = active && Array.from(rail.querySelectorAll("[data-rail-item]")).find((control) => control.getAttribute("data-rail-item") === active);
      if (successor && !successor.disabled && document.activeElement !== successor) successor.focus({ preventScroll: true });
    }
    // Compact drawer state (CSS presents it only at the drawer breakpoint).
    const setOpen = (open) => { if (open) rail.setAttribute("data-open", ""); else rail.removeAttribute("data-open"); };
    render(options.items || []);
    setOpen(options.open);
    navigationRails.set(rail, (next = {}) => {
      if (Object.prototype.hasOwnProperty.call(next, "onSelect")) onSelect = next.onSelect;
      if (Object.prototype.hasOwnProperty.call(next, "open")) setOpen(next.open);
      if (Object.prototype.hasOwnProperty.call(next, "items")) render(next.items);
    });
    return rail;
  }
  navigationRail.configure = (rail, next) => {
    const configure = navigationRails.get(rail);
    if (!configure) throw new TypeError("unknown navigation rail");
    configure(next); return rail;
  };

  function floatingPanel(options = {}) {
    const document = resolveDocument(options);
    const presentation = options.presentation || "standard", tone = options.tone ?? "default";
    if (!["default", "linked"].includes(tone)) throw new TypeError("unsupported floatingPanel tone");
    // REQ-PAP-361 / DET-PAP-354: toolbar is the one contextual action-strip
    // surface shared by Library preview strips and the inline editor.
    // REQ-PAP-387 / DET-PAP-383 (issue #1486): compose is the toolbar surface
    // stacked around a short text entry, such as the comment box.
    if (!["standard", "attached", "toolbar", "compose"].includes(presentation)) throw new TypeError("unsupported floatingPanel presentation");
    const element = node(options.tagName || "aside", { document, id: options.id, className: ["floating-panel", ...(presentation !== "standard" ? ["floating-panel--" + presentation] : []), ...(tone === "linked" ? ["floating-panel--linked"] : []), ...classes(options.className)], content: options.content, attributes: { role: options.role || "status", ...(options.attributes || {}) } });
    element.hidden = Boolean(options.hidden);
    return element;
  }

  // REQ-PAP-363 / DET-PAP-357 (issue #1146): text edited where it stands.
  // Plain text only; its focus frame is the one the inline document editor's
  // active passage shows (REQ-PAP-361), so both editors look alike. Owners
  // compose the Save/Cancel toolbar from floatingPanel({presentation:'toolbar'}).
  function inlineEditable(options = {}) {
    const document = resolveDocument(options);
    if (!options.label) throw new TypeError("inlineEditable requires a label");
    return node(options.tagName || "span", { document, id: options.id, className: ["inline-editable", ...classes(options.className)], text: String(options.text ?? ""),
      attributes: { contenteditable: "plaintext-only", role: "textbox", "aria-label": options.label, "aria-multiline": options.multiline ? "true" : "false",
        spellcheck: "true", ...(options.attributes || {}) } });
  }

  // DET-PAP-218 / REQ-PAP-236: one point-and-explain step. Composes the
  // info Card; Signal owns the frame, caret, and docked fallback.
  const liveSpotlights = new WeakMap();
  const spotlightAnchors = new WeakMap();
  const SPOTLIGHT_DOCK_WIDTH = 360;
  const SPOTLIGHT_GAP = 8;
  const SPOTLIGHT_MARGIN = 16;
  const SPOTLIGHT_CARET = 8;

  function readBox(value) {
    if (!value) return null;
    const left = Number(value.left) || 0;
    const top = Number(value.top) || 0;
    const width = Number(value.width) || 0;
    const height = Number(value.height) || 0;
    return {
      left,
      top,
      width,
      height,
      right: value.right != null ? Number(value.right) : left + width,
      bottom: value.bottom != null ? Number(value.bottom) : top + height,
    };
  }

  function boxesOverlap(a, b) {
    return a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
  }

  function measureBox(target) {
    if (!target || typeof target.getBoundingClientRect !== "function") return null;
    return readBox(target.getBoundingClientRect());
  }

  function placeSpotlight(input = {}) {
    const viewport = {
      width: Number(input.viewport && input.viewport.width) || 0,
      height: Number(input.viewport && input.viewport.height) || 0,
    };
    // Persistent chrome at the block end (a status footer) starts here; the
    // card stays above it (issue #1191).
    const endEdge = Number(input.endEdge) || 0;
    if (endEdge > 0 && (!viewport.height || endEdge < viewport.height)) viewport.height = endEdge;
    const size = {
      width: Number(input.size && input.size.width) || 0,
      height: Number(input.size && input.size.height) || 0,
    };
    const caret = input.caret == null ? SPOTLIGHT_CARET : Number(input.caret);
    const gap = input.gap == null ? SPOTLIGHT_GAP : Number(input.gap);
    const margin = input.margin == null ? SPOTLIGHT_MARGIN : Number(input.margin);
    const besideAnchor = input.side === "end";
    const preferred = input.side === "above" ? "above" : "below";
    const anchor = readBox(input.anchor);
    const header = readBox(input.header);
    const forceDock = Boolean(input.docked) || viewport.width <= SPOTLIGHT_DOCK_WIDTH || !anchor;
    // Persistent chrome at the inline start (a workspace rail) ends here; the
    // card keeps clear of it, docked or pointing (issue #1191).
    const start = Math.max(0, Number(input.startEdge) || 0) + margin;

    function dockedPlacement() {
      const band = Math.max(header ? header.bottom : 0, anchor ? anchor.bottom : 0);
      let top = band > 0 ? band + gap : margin;
      let left = start;
      if (viewport.width && left + size.width > viewport.width - margin) {
        left = Math.max(start, viewport.width - margin - size.width);
      }
      if (viewport.height && top + size.height > viewport.height - margin) {
        top = Math.max(margin, viewport.height - margin - size.height);
      }
      return { docked: true, side: preferred, top, left, caretLeft: 0, caretHidden: true, caret };
    }

    if (forceDock) return dockedPlacement();

    // Beside the anchor at its inline end, caret pointing back at it: for
    // controls in a vertical rail, where a card above or below would cover the
    // neighbouring entries (issue #1191).
    if (besideAnchor) {
      // Past the rail's edge when the anchor sits inside the rail.
      const left = Math.max(anchor.right, Math.max(0, Number(input.startEdge) || 0)) + gap;
      const middle = anchor.top + anchor.height / 2;
      // The caret leaves the card body, not the step caption beside it. The
      // caption sits above the body unless the anchor is so near the top that
      // the caret could not reach it past the caption; then it moves below.
      const bodyHeight = input.body ? Number(input.body.height) || size.height : size.height;
      const captionBlock = input.body ? Math.max(0, size.height - bodyHeight) : 0;
      const captionBelow = captionBlock > 0 && middle - margin - caret < captionBlock;
      const bodyTop = captionBelow ? 0 : captionBlock;
      const maxTop = viewport.height ? Math.max(margin, viewport.height - margin - size.height) : middle;
      const top = Math.min(Math.max(middle - bodyTop - bodyHeight / 2, margin), maxTop);
      const caretTop = Math.min(Math.max(middle - top - caret, bodyTop), bodyTop + Math.max(0, bodyHeight - caret * 2));
      if (!viewport.width || left + size.width <= viewport.width - margin) {
        return { docked: false, side: "end", top, left, caretLeft: 0, caretTop, caretHidden: false, caret, captionBelow };
      }
    }

    function trySide(side) {
      const top = side === "below" ? anchor.bottom + gap : anchor.top - gap - size.height;
      const center = anchor.left + anchor.width / 2;
      let left = center - size.width / 2;
      const maxLeft = viewport.width ? Math.max(start, viewport.width - margin - size.width) : left;
      left = Math.min(Math.max(left, start), maxLeft);
      const maxCaret = Math.max(0, size.width - caret * 2);
      const caretLeft = Math.min(Math.max(center - left - caret, 0), maxCaret);
      const box = { left, top, right: left + size.width, bottom: top + size.height };
      const fits = side === "below"
        ? (!viewport.height || box.bottom <= viewport.height - margin)
        : box.top >= margin;
      return { docked: false, side, top, left, caretLeft, caretHidden: false, caret, box, fits };
    }

    let placement = trySide(preferred);
    if (!placement.fits || boxesOverlap(placement.box, anchor)) {
      const alt = trySide(preferred === "below" ? "above" : "below");
      if (alt.fits && !boxesOverlap(alt.box, anchor)) placement = alt;
    }
    if (!placement.fits || boxesOverlap(placement.box, anchor)) return dockedPlacement();
    return {
      docked: false,
      side: placement.side,
      top: placement.top,
      left: placement.left,
      caretLeft: placement.caretLeft,
      caretHidden: false,
      caret,
    };
  }

  function applySpotlightPlacement(element, placed) {
    if (placed.docked) element.classList.add("spotlight--docked");
    else element.classList.remove("spotlight--docked");
    element.setAttribute("data-side", placed.side);
    if (placed.captionBelow && !placed.docked) element.setAttribute("data-caption", "below");
    else element.removeAttribute("data-caption");
    const caret = element.querySelector(".spotlight__caret");
    if (caret) caret.hidden = Boolean(placed.caretHidden || placed.docked);
    const style = element.style || {};
    const top = `${Math.round(placed.top)}px`;
    const left = `${Math.round(placed.left)}px`;
    style.insetBlockStart = "auto";
    style.insetInlineStart = "auto";
    style.top = top;
    style.left = left;
    if (placed.position) style.position = placed.position;
    if (caret) {
      const beside = placed.side === "end" && !placed.docked;
      caret.style.insetInlineStart = beside ? "" : "auto";
      caret.style.left = placed.docked || beside ? "" : `${Math.round(placed.caretLeft)}px`;
      caret.style.top = beside ? `${Math.round(placed.caretTop)}px` : "";
    }
  }

  function spotlightBody(element) {
    const body = element.querySelector && element.querySelector(":scope > .card");
    return body && typeof body.offsetTop === "number" && body.offsetHeight ? { top: body.offsetTop, height: body.offsetHeight } : null;
  }

  function layoutSpotlight(element, options = {}) {
    if (!element || !String(element.className || "").split(/\s+/).includes("spotlight")) {
      throw new TypeError("spotlight element is required");
    }
    const document = element.ownerDocument || resolveDocument(options);
    const view = document.defaultView || root;
    const anchor = options.anchor || spotlightAnchors.get(element) || null;
    if (Object.prototype.hasOwnProperty.call(options, "anchor")) {
      if (options.anchor) spotlightAnchors.set(element, options.anchor);
      else spotlightAnchors.delete(element);
    }
    const header = options.header
      || (document.querySelector && document.querySelector(".headerbar"))
      || (element.parentElement && element.parentElement.closest
        && element.parentElement.closest("[data-signal-component]")
        && element.parentElement.closest("[data-signal-component]").querySelector(".constructor-specimen__header"));
    const parent = element.parentElement;
    const local = Boolean(parent && String(parent.className || "").split(/\s+/).includes("spotlight-specimen"));
    const viewport = { width: Number(view.innerWidth) || 0, height: Number(view.innerHeight) || 0 };
    const headerBox = measureBox(header);
    const side = options.side || element.getAttribute("data-side") || "below";

    function placeWithSize(size) {
      const placed = placeSpotlight({
        anchor: measureBox(anchor),
        viewport,
        size,
        header: headerBox,
        docked: options.docked,
        side,
        startEdge: options.startEdge,
        endEdge: options.endEdge,
        body: spotlightBody(element),
      });
      const origin = local ? measureBox(parent) : { left: 0, top: 0 };
      let top = placed.top - (origin ? origin.top : 0);
      let left = placed.left - (origin ? origin.left : 0);
      let caretLeft = placed.caretLeft;
      if (local && origin) {
        const maxLeft = Math.max(0, origin.width - size.width);
        left = Math.min(Math.max(0, left), maxLeft);
        const measured = measureBox(anchor);
        if (measured && !placed.docked && !placed.caretHidden) {
          const caret = placed.caret || SPOTLIGHT_CARET;
          const maxCaret = Math.max(0, size.width - caret * 2);
          caretLeft = Math.min(
            Math.max(measured.left + measured.width / 2 - (origin.left + left) - caret, 0),
            maxCaret,
          );
        }
      }
      applySpotlightPlacement(element, {
        ...placed,
        top,
        left,
        caretLeft,
        position: local ? "absolute" : "fixed",
      });
      return { ...placed, top, left, caretLeft };
    }

    // The side shapes the layout (a beside card shows its caption first), so
    // it is applied before the card is measured.
    if (options.side) element.setAttribute("data-side", options.side);
    const sizeBox = measureBox(element) || { width: 0, height: 0 };
    const first = options.size || {
      width: sizeBox.width || 320,
      height: sizeBox.height || 160,
    };
    const placed = placeWithSize(first);
    const again = measureBox(element);
    if (again && (Math.abs(again.width - first.width) > 1 || Math.abs(again.height - first.height) > 1)) {
      return placeWithSize({ width: again.width, height: again.height });
    }
    return placed;
  }

  function spotlight(options = {}) {
    const document = resolveDocument(options);
    if (options.title != null && typeof options.title !== "string" && !isNode(document, options.title)) {
      throw new TypeError("spotlight title must be text or a Node");
    }
    const docked = Boolean(options.docked);
    const side = options.side || "below";
    const note = card({
      document,
      surface: "info",
            title: options.title,
      supporting: options.supporting,
      content: options.content,
      actions: options.actions,
      control: options.control,
      attributes: { role: "note" },
    });
    const caret = node("span", {
      document,
      className: "spotlight__caret",
      attributes: { "aria-hidden": "true" },
    });
    caret.hidden = docked;
    const caption = options.caption == null || options.caption === ""
      ? null
      : node("p", { document, className: "caption spotlight__caption", content: String(options.caption) });
    const existing = liveSpotlights.get(document);
    if (existing && existing.parentNode) {
      if (typeof existing.remove === "function") existing.remove();
      else existing.parentNode.removeChild(existing);
    }
    const root = node(options.tagName || "aside", {
      document,
      id: options.id || "spotlight",
      className: ["spotlight", ...(docked ? ["spotlight--docked"] : []), ...classes(options.className)],
      content: [caret, note, caption].filter(Boolean),
      attributes: {
        role: options.role || "note",
        "data-side": side,
        ...(options.attributes || {}),
      },
    });
    root.hidden = Boolean(options.hidden);
    if (options.anchor) spotlightAnchors.set(root, options.anchor);
    liveSpotlights.set(document, root);
    return root;
  }

  spotlight.place = placeSpotlight;
  spotlight.layout = layoutSpotlight;

  spotlight.configure = function configureSpotlight(element, options = {}) {
    if (!element || !String(element.className || "").split(/\s+/).includes("spotlight")) {
      throw new TypeError("spotlight element is required");
    }
    if (Object.prototype.hasOwnProperty.call(options, "hidden")) {
      element.hidden = Boolean(options.hidden);
    }
    if (options.side) element.setAttribute("data-side", String(options.side));
    if (Object.prototype.hasOwnProperty.call(options, "docked")) {
      if (options.docked) element.classList.add("spotlight--docked");
      else element.classList.remove("spotlight--docked");
      const caret = element.querySelector(".spotlight__caret");
      if (caret) caret.hidden = Boolean(options.docked);
    }
    if (Object.prototype.hasOwnProperty.call(options, "anchor")) {
      if (options.anchor) spotlightAnchors.set(element, options.anchor);
      else spotlightAnchors.delete(element);
    }
    if (Object.prototype.hasOwnProperty.call(options, "caption")) {
      let caption = element.querySelector(".spotlight__caption");
      if (options.caption == null || options.caption === "") {
        if (caption && caption.parentNode) caption.parentNode.removeChild(caption);
      } else if (caption) {
        caption.textContent = String(options.caption);
      } else {
        const document = element.ownerDocument || resolveDocument(options);
        caption = node("p", { document, className: "caption spotlight__caption", content: String(options.caption) });
        element.appendChild(caption);
      }
    }
    const title = element.querySelector(".card__title");
    if (options.title != null && title) title.textContent = String(options.title);
    const supporting = element.querySelector(".card__supporting");
    if (options.supporting != null && supporting) supporting.textContent = String(options.supporting);
    if (element.parentNode && (options.anchor || options.docked != null || options.side || options.size)) {
      layoutSpotlight(element, options);
    }
    return element;
  };

  // REQ-PAP-319 / DET-PAP-314: inert specimen activation, separate from live preview.
  function previewSurface(options = {}) {
    if (!options.label) throw new TypeError("previewSurface label is required");
    const intent = options.intent || "zoom";
    if (!["zoom", "open"].includes(intent)) throw new TypeError("unsupported previewSurface intent");
    const content = node("span", {document: resolveDocument(options), className: "preview-surface__content", content: options.content, attributes: {"aria-hidden": "true", inert: ""}});
    const element = node("button", {document: resolveDocument(options), className: ["preview-surface", ...(intent === "open" ? ["preview-surface--open"] : [])], content, attributes: {type: "button", "aria-label": options.label}});
    element.disabled = Boolean(options.disabled);
    const dragPx = 5;
    let origin = null;
    element.addEventListener("pointerdown", event => {
      origin = { x: Number(event.clientX) || 0, y: Number(event.clientY) || 0 };
      delete element.dataset.dragCompleted;
    });
    element.addEventListener("pointermove", event => {
      if (!origin) return;
      const dx = (Number(event.clientX) || 0) - origin.x;
      const dy = (Number(event.clientY) || 0) - origin.y;
      if (Math.hypot(dx, dy) >= dragPx) element.dataset.dragCompleted = "true";
    });
    element.addEventListener("pointerup", () => { origin = null; });
    element.addEventListener("pointercancel", () => { origin = null; });
    element.addEventListener("click", event => {
      event.stopPropagation();
      const dragged = element.dataset.dragCompleted === "true";
      delete element.dataset.dragCompleted;
      if (element.disabled || dragged) return;
      if (options.onActivate) options.onActivate(event);
    });
    return element;
  }

  function scrollRegion(options = {}) {
    // REQ-PAP-337 / DET-PAP-332: fill a bounded parent for workspace navigation.
    if (options.fill != null && typeof options.fill !== "boolean") throw new TypeError("scrollRegion fill must be a boolean");
    return node(options.tagName || "div", { document: resolveDocument(options), className: ["scroll-region", ...(options.fill ? ["scroll-region--fill"] : []), ...classes(options.className)], content: options.content, attributes: options.attributes });
  }

  // REQ-PAP-364 / DET-PAP-359 (issue #1092): two aligned columns on one shared
  // scroll. An end-column item sits level with the start-column entry it follows.
  function timelineRow(options = {}) {
    const document = resolveDocument(options);
    const cell = (side, content) => node("div", { document, className: ["timeline__cell", `timeline__cell--${side}`], content });
    return node("div", {
      document,
      className: ["timeline__row", ...classes(options.className)],
      attributes: { ...(options.attributes || {}), role: "listitem", "data-timeline-row-id": options.id == null ? null : String(options.id) },
      content: [cell("start", options.start), cell("end", options.end)],
    });
  }

  function timeline(options = {}) {
    const document = resolveDocument(options);
    if (options.label == null || !String(options.label).trim()) throw new TypeError("timeline label is required");
    const headings = options.headings || null;
    const head = headings ? node("div", { document, className: "timeline__head", content: [
      node("p", { document, className: "eyebrow", content: headings.start }),
      node("p", { document, className: "eyebrow", content: headings.end }),
    ] }) : null;
    const rows = node("div", {
      document,
      className: "timeline__rows",
      attributes: { role: "list", "aria-label": String(options.label) },
      content: (options.rows || []).map((row) => (isNode(document, row) ? row : timelineRow({ document, ...row }))),
    });
    return node("div", { document, className: ["timeline", ...classes(options.className)], attributes: options.attributes, content: [head, rows].filter(Boolean) });
  }

  // REQ-PAP-468 / DET-PAP-492 (issue #2359): collapsible horizontal top version
  // timeline docked above #canvas-stage, composing existing Signal primitives.
  function versionTimeline(options = {}) {
    const document = resolveDocument(options);
    const labels = {
      region: "Version history",
      older: "Older version",
      newer: "Newer version",
      compare: "Compare",
      close: "Close version history",
      prevChange: "Previous change",
      nextChange: "Next change",
      readOnly: "Read-only",
      handover: "Handover",
      ...(options.labels || {}),
    };
    const root = node("section", {
      document,
      id: options.id || "version-timeline",
      className: ["version-timeline", ...classes(options.className)],
      attributes: {
        role: "region",
        "aria-label": labels.region,
        ...(options.attributes || {}),
      },
    });
    root.hidden = !options.open;

    const olderBtn = iconButton({
      document,
      symbol: "chevron_left",
      label: labels.older,
      tooltip: labels.older,
      variant: "quiet",
      disabled: options.canStepOlder === false,
      attributes: { "data-version-step": "older" },
      onClick: options.onStepOlder,
    });
    const newerBtn = iconButton({
      document,
      symbol: "chevron_right",
      label: labels.newer,
      tooltip: labels.newer,
      variant: "quiet",
      disabled: options.canStepNewer === false,
      attributes: { "data-version-step": "newer" },
      onClick: options.onStepNewer,
    });

    const track = node("div", {
      document,
      className: "version-timeline__track",
      attributes: { role: "list", "aria-label": labels.region },
    });

    const nodes = Array.isArray(options.nodes) ? options.nodes : [];
    for (let idx = 0; idx < nodes.length; idx += 1) {
      const item = nodes[idx];
      if (item.handoverBoundary) {
        const divider = node("div", {
          document,
          className: "version-timeline__handover",
          attributes: { "data-version-handover": String(item.key) },
          content: badge({
            document,
            text: item.handoverBoundary.label || labels.handover,
            variant: "info",
            leading: { symbol: "switch_account", iconSize: 14 },
          }),
        });
        track.appendChild(divider);
      }

      const active = Boolean(item.selected || item.compareRole);
      const isFirst = idx === 0;
      const isLast = idx === nodes.length - 1;
      const accessibleParts = [item.title || item.shortTitle || ""];
      if (item.timestamp) accessibleParts.push(item.timestamp);
      if (item.badge && item.badge.text) accessibleParts.push(item.badge.text);
      if (item.meta) accessibleParts.push(item.meta);

      const labelEl = node("span", {
        document,
        className: "version-timeline__node-label",
        text: item.shortTitle || item.title || "",
      });
      const leftArm = node("span", {
        document,
        className: ["version-timeline__rail-arm", "version-timeline__rail-arm--left", item.rangeLeft ? "is-range" : ""].filter(Boolean),
        attributes: { "aria-hidden": "true" },
      });
      const dotEl = node("span", {
        document,
        className: [
          "version-timeline__dot",
          active ? "is-active" : "",
          item.isDraft ? "is-draft" : "",
          item.status && item.status !== "intact" ? `is-${item.status}` : "",
        ].filter(Boolean),
        attributes: { "aria-hidden": "true" },
      });
      const rightArm = node("span", {
        document,
        className: ["version-timeline__rail-arm", "version-timeline__rail-arm--right", item.rangeRight ? "is-range" : ""].filter(Boolean),
        attributes: { "aria-hidden": "true" },
      });
      const railEl = node("span", {
        document,
        className: "version-timeline__node-rail",
        attributes: { "aria-hidden": "true" },
        content: [leftArm, dotEl, rightArm],
      });
      const subText = item.shortTime || item.timestamp || (item.badge && item.badge.text) || "";
      const subEl = node("span", {
        document,
        className: [
          "version-timeline__node-sub",
          item.status && item.status !== "intact" ? `is-${item.status}` : "",
        ].filter(Boolean),
        text: subText,
      });

      const nodeEvents = {};
      const clickHandler = item.onSelect || (options.onSelectNode ? () => options.onSelectNode(item.key) : null);
      if (typeof clickHandler === "function") nodeEvents.click = clickHandler;
      if (typeof options.onHoverNode === "function") {
        nodeEvents.mouseenter = () => options.onHoverNode(item.key, btn, false);
        nodeEvents.focus = () => options.onHoverNode(item.key, btn, true);
      }
      if (typeof options.onLeaveNode === "function") {
        nodeEvents.mouseleave = () => options.onLeaveNode(item.key, btn);
        nodeEvents.blur = () => options.onLeaveNode(item.key, btn);
      }
      const btn = node("button", {
        document,
        className: [
          "version-timeline__node",
          isFirst ? "is-first" : "",
          isLast ? "is-last" : "",
          item.selected ? "is-selected" : "",
          item.compareRole ? `is-compare-${item.compareRole}` : "",
          item.status && item.status !== "intact" ? `is-${item.status}` : "",
        ].filter(Boolean),
        attributes: {
          type: "button",
          "data-version-key": String(item.key),
          "data-version-status": item.status || "intact",
          "aria-pressed": String(active),
          "aria-label": accessibleParts.filter(Boolean).join(" · "),
          ...(item.tooltip ? { title: String(item.tooltip) } : {}),
        },
        content: [labelEl, railEl, subEl],
        ...(Object.keys(nodeEvents).length ? { on: nodeEvents } : {}),
      });
      const itemNode = node("div", {
        document,
        className: "version-timeline__item",
        attributes: { role: "listitem" },
        content: btn,
      });
      track.appendChild(itemNode);
    }

    const compareBtn = options.showCompare === false ? null : button({
      document,
      text: labels.compare,
      variant: options.compareActive ? "primary" : "toolbar",
      leadingSymbol: "compare",
      disabled: options.canCompare === false,
      attributes: {
        "data-version-action": "compare",
        "aria-pressed": String(Boolean(options.compareActive)),
      },
      onClick: options.onToggleCompare,
    });
    const closeBtn = iconButton({
      document,
      symbol: "close",
      label: labels.close,
      tooltip: labels.close,
      variant: "quiet",
      attributes: { "data-version-action": "close" },
      onClick: options.onClose,
    });

    const controlsGroup = node("div", {
      document,
      className: "version-timeline__controls",
      content: [olderBtn, newerBtn, compareBtn, closeBtn].filter(Boolean),
    });
    const strip = node("div", {
      document,
      className: "version-timeline__strip",
      content: [track, controlsGroup],
    });
    root.appendChild(strip);

    if (options.loading && options.loadingText) {
      root.appendChild(node("p", { document, className: "caption version-timeline__status", text: options.loadingText }));
    } else if (options.error) {
      root.appendChild(node("p", { document, className: "caption version-timeline__status version-timeline__status--error", text: options.error }));
    } else if (!nodes.length && options.emptyText) {
      root.appendChild(node("p", { document, className: "caption version-timeline__status", text: options.emptyText }));
    }

    if (options.bar) {
      const bar = options.bar;
      const infoChildren = [];
      if (bar.readOnly !== false) {
        infoChildren.push(badge({
          document,
          text: bar.readOnlyText || labels.readOnly,
          variant: bar.badgeVariant || "info",
          leading: { symbol: "lock", iconSize: 14 },
        }));
      }
      if (bar.summaryText) {
        infoChildren.push(node("span", { document, className: "version-timeline__summary", text: bar.summaryText }));
      }
      if (bar.unavailableMessage) {
        infoChildren.push(node("span", { document, className: "version-timeline__warning", text: bar.unavailableMessage }));
      }

      const controls = [];
      if (bar.diff) {
        const d = bar.diff;
        const stepper = node("div", {
          document,
          className: "version-timeline__stepper",
          content: [
            node("span", {
              document,
              className: "caption version-timeline__counter",
              attributes: { "data-diff-counter": "true" },
              text: d.counterText || "",
            }),
            iconButton({
              document,
              symbol: "chevron_left",
              label: labels.prevChange,
              tooltip: labels.prevChange,
              variant: "quiet",
              disabled: !d.canPrev,
              attributes: { "data-diff-step": "prev" },
              onClick: d.onPrev,
            }),
            iconButton({
              document,
              symbol: "chevron_right",
              label: labels.nextChange,
              tooltip: labels.nextChange,
              variant: "quiet",
              disabled: !d.canNext,
              attributes: { "data-diff-step": "next" },
              onClick: d.onNext,
            }),
          ],
        });
        controls.push(stepper);
        if (d.sideBySideAvailable) {
          controls.push(button({
            document,
            text: d.sideBySideLabel || "Side by side",
            variant: d.sideBySide ? "primary" : "toolbar",
            attributes: {
              "data-version-action": "side-by-side",
              "aria-pressed": String(Boolean(d.sideBySide)),
            },
            onClick: d.onToggleSideBySide,
          }));
        }
      }

      const actions = [];
      if (bar.actions?.explain) {
        actions.push(button({
          document,
          text: bar.actions.explain.label,
          variant: "toolbar",
          leadingSymbol: "chat",
          disabled: Boolean(bar.actions.explain.disabled),
          attributes: { "data-version-action": "explain" },
          onClick: bar.actions.explain.onClick,
        }));
      }
      if (bar.actions?.proof) {
        actions.push(button({
          document,
          text: bar.actions.proof.label,
          variant: bar.actions.proof.active ? "primary" : "toolbar",
          leadingSymbol: "info",
          disabled: Boolean(bar.actions.proof.disabled),
          attributes: { "data-version-action": "proof", "aria-expanded": String(Boolean(bar.actions.proof.active)) },
          onClick: bar.actions.proof.onClick,
        }));
      }
      if (bar.actions?.download) {
        actions.push(button({
          document,
          text: bar.actions.download.label,
          variant: "toolbar",
          leadingSymbol: "download",
          disabled: Boolean(bar.actions.download.disabled),
          attributes: { "data-version-action": "download" },
          onClick: bar.actions.download.onClick,
        }));
      }
      if (bar.actions?.share) {
        actions.push(button({
          document,
          text: bar.actions.share.label,
          variant: "toolbar",
          leadingSymbol: "share",
          disabled: Boolean(bar.actions.share.disabled),
          attributes: { "data-version-action": "share" },
          onClick: bar.actions.share.onClick,
        }));
      }
      if (bar.actions?.returnToCurrent) {
        actions.push(button({
          document,
          text: bar.actions.returnToCurrent.label,
          variant: "primary",
          attributes: { "data-version-action": "return" },
          onClick: bar.actions.returnToCurrent.onClick,
        }));
      }

      const barEl = node("div", {
        document,
        className: "version-timeline__bar",
        content: [
          node("div", { document, className: "version-timeline__bar-info", content: infoChildren }),
          ...controls,
          actions.length ? actionGroup({ document, actions }) : null,
        ].filter(Boolean),
      });
      root.appendChild(barEl);
    }

    if (options.selectedChange) {
      const ch = options.selectedChange;
      const changeActions = [];
      if (ch.onAsk) {
        changeActions.push(button({
          document,
          text: ch.askLabel || "Ask about this change",
          variant: "toolbar",
          leadingSymbol: "chat",
          attributes: { "data-version-action": "ask-change" },
          onClick: ch.onAsk,
        }));
      }
      if (ch.onBringBack) {
        changeActions.push(button({
          document,
          text: ch.bringBackLabel || "Bring back old version",
          variant: "secondary",
          leadingSymbol: "undo",
          attributes: { "data-version-action": "bring-back-change" },
          onClick: ch.onBringBack,
        }));
      }
      if (ch.onClose) {
        changeActions.push(iconButton({
          document,
          symbol: "close",
          label: ch.closeLabel || labels.close,
          tooltip: ch.closeLabel || labels.close,
          variant: "quiet",
          attributes: { "data-version-action": "close-change" },
          onClick: ch.onClose,
        }));
      }
      root.appendChild(node("div", {
        document,
        className: "version-timeline__change-bar",
        content: [
          node("span", {
            document,
            className: "caption version-timeline__change-summary",
            text: ch.summary || "",
          }),
          changeActions.length ? actionGroup({ document, actions: changeActions }) : null,
        ].filter(Boolean),
      }));
    }

    if (options.proof) {
      const p = options.proof;
      const proofFacts = (p.facts || []).map((f) => ({
        label: f.label,
        value: f.code ? fingerprint({ document, value: f.value }) : f.value,
      }));
      const closeProof = iconButton({
        document,
        symbol: "close",
        label: p.closeLabel || labels.close,
        tooltip: p.closeLabel || labels.close,
        variant: "quiet",
        attributes: { "data-version-action": "close-proof" },
        onClick: p.onClose,
      });
      const proofCard = card({
        document,
        className: "version-timeline__proof-card",
        title: p.title,
        supporting: p.supporting,
        contextActions: [closeProof],
        content: [
          factsGrid({ document, density: "compact", inset: true, facts: proofFacts }),
        ],
      });
      root.appendChild(node("div", {
        document,
        className: "version-timeline__proof",
        content: proofCard,
      }));
    }

    return root;
  }

  versionTimeline.anchorRight = function anchorVersionTimelineRight(root) {
    const track = root && root.querySelector ? root.querySelector(".version-timeline__track") : null;
    if (track && typeof track.scrollWidth === "number") {
      track.scrollLeft = track.scrollWidth;
    }
  };

  versionTimeline.previewCard = function versionTimelinePreviewCard(options = {}) {
    const document = resolveDocument(options);
    let sheetContent = null;
    if (options.status === "absent" || options.status === "corrupt") {
      sheetContent = node("div", {
        document,
        className: "version-timeline__thumb-empty",
        content: [
          materialIcon({
            document,
            symbol: options.status === "absent" ? "visibility_off" : "warning",
            size: 20,
          }),
          node("span", { document, className: "caption", text: options.statusLabel || options.title || "" }),
        ],
      });
    } else if (options.loading) {
      sheetContent = node("div", {
        document,
        className: "version-timeline__thumb-empty",
        content: node("span", { document, className: "caption", text: options.loadingText || "" }),
      });
    } else if (options.previewHtml) {
      const frame = node("iframe", {
        document,
        className: "version-timeline__thumb-frame",
        attributes: { tabindex: "-1", "aria-hidden": "true" },
      });
      frame.setAttribute("sandbox", "");
      frame.srcdoc = String(options.previewHtml);
      sheetContent = frame;
    }

    const thumbEl = node("div", {
      document,
      className: "version-timeline__thumb",
      content: sheetContent,
    });

    const info = node("div", {
      document,
      className: "version-timeline__popover-info",
      content: [
        node("div", { document, className: "version-timeline__popover-title", text: options.title || "" }),
        options.timestamp ? node("div", { document, className: "caption version-timeline__popover-time", text: options.timestamp }) : null,
        options.meta ? node("div", { document, className: "caption version-timeline__popover-meta", text: options.meta }) : null,
      ].filter(Boolean),
    });

    const actionButtons = [];
    if (options.onPreview) {
      actionButtons.push(button({
        document,
        text: options.previewLabel || "Preview",
        variant: "toolbar",
        className: "version-timeline__popover-action",
        attributes: { "data-version-popover-action": "preview" },
        onClick: options.onPreview,
      }));
    }
    if (options.onCompare) {
      actionButtons.push(button({
        document,
        text: options.compareLabel || "Compare",
        variant: "toolbar",
        className: "version-timeline__popover-action",
        attributes: { "data-version-popover-action": "compare" },
        onClick: options.onCompare,
      }));
    }
    if (options.onProof) {
      actionButtons.push(button({
        document,
        text: options.proofLabel || "Proof",
        variant: "toolbar",
        className: "version-timeline__popover-action",
        attributes: { "data-version-popover-action": "proof" },
        onClick: options.onProof,
      }));
    }

    const caretEl = node("span", {
      document,
      className: "version-timeline__popover-caret",
      attributes: { "aria-hidden": "true" },
    });

    const cardEvents = {};
    if (typeof options.onMouseEnter === "function") cardEvents.mouseenter = options.onMouseEnter;
    if (typeof options.onMouseLeave === "function") cardEvents.mouseleave = options.onMouseLeave;
    const cardEl = node("div", {
      document,
      className: ["floating-panel", "version-timeline__popover"],
      attributes: {
        role: "dialog",
        "aria-label": options.title || "Version preview",
        ...(options.key != null ? { "data-version-popover": String(options.key) } : {}),
      },
      content: [
        caretEl,
        thumbEl,
        info,
        actionButtons.length
          ? node("div", { document, className: "version-timeline__popover-actions", content: actionButtons })
          : null,
      ].filter(Boolean),
      ...(Object.keys(cardEvents).length ? { on: cardEvents } : {}),
    });
    return cardEl;
  };

  function paneSeparator(options = {}) {
    const document = resolveDocument(options);
    if (options.label == null || !String(options.label).trim()) throw new TypeError("paneSeparator label is required");
    const side = options.side || "end";
    if (!["start", "end"].includes(side)) throw new TypeError("paneSeparator side must be start or end");
    const valueMin = options.valueMin == null ? 280 : Number(options.valueMin);
    const valueMax = options.valueMax == null ? 640 : Number(options.valueMax);
    const valueNow = options.valueNow == null ? valueMin : Number(options.valueNow);
    if (![valueMin, valueMax, valueNow].every(Number.isFinite)) throw new TypeError("paneSeparator values must be finite");
    return node("div", {
      document,
      id: options.id,
      className: ["pane-separator", `pane-separator--${side}`, ...classes(options.className)],
      attributes: {
        role: "separator",
        tabindex: options.tabIndex == null ? "0" : String(options.tabIndex),
        "aria-orientation": "vertical",
        "aria-label": String(options.label),
        "aria-valuemin": String(valueMin),
        "aria-valuemax": String(valueMax),
        "aria-valuenow": String(valueNow),
        ...(options.attributes || {}),
      },
    });
  }

  paneSeparator.configure = function configurePaneSeparator(element, options = {}) {
    if (!element || String(element.tagName).toUpperCase() !== "DIV") throw new TypeError("paneSeparator element is required");
    if (options.valueMin != null) element.setAttribute("aria-valuemin", String(options.valueMin));
    if (options.valueMax != null) element.setAttribute("aria-valuemax", String(options.valueMax));
    if (options.valueNow != null) element.setAttribute("aria-valuenow", String(options.valueNow));
    if (options.label != null) element.setAttribute("aria-label", String(options.label));
    if (Object.prototype.hasOwnProperty.call(options, "active")) {
      if (options.active) element.setAttribute("data-active", "");
      else element.removeAttribute("data-active");
    }
    return element;
  };

  // The skill picker surface (DET-PAP-268 family, issue #470, stage one):
  // the slash-triggered popover above the composer. One row per matching
  // skill — its name in bold, its description beneath — with one active row.
  function skillPicker(options = {}) {
    const document = resolveDocument(options);
    const items = options.items || [];
    const picker = node("div", { document, id: "skillpicker", className: "skillpickerbar", attributes: options.attributes });
    items.forEach((item, index) => {
      const row = button({
        document,
        baseClass: false,
        className: ["sk", index === (options.activeIndex || 0) ? "active" : ""].filter(Boolean),
        content: [
          node("b", { document, content: "/" + item.name }),
          node("small", { document, content: item.description }),
        ],
        onClick: item.onPick,
      });
      row.dataset.name = item.name;
      picker.appendChild(row);
    });
    picker.hidden = items.length === 0;
    return picker;
  }

  // The review surfaces (DET-PAP-268, issues #470/#502): reviewPane is the
  // one public owner and builds every numbered tile itself from comment
  // descriptors; reviewComment is its internal helper.
  // commentCompose stays public as the comment dialog.
  function reviewComment(options = {}) {
    const document = resolveDocument(options);
    const row = node("div", { document, className: "review-list-row" });
    if (options.deletable) {
      row.appendChild(node("div", { document, className: ["swipe-act", "left", "delete"], content: options.deleteLabel || "DELETE" }));
    }
    const decision = options.decision;
    const statuses = [];
    if (options.badge) {
      statuses.push(badge({
        document,
        text: options.badge.text,
        variant: options.badge.variant,
        attributes: options.badge.attributes,
      }));
    }
    const actions = [];
    const actionClick = (handler) => (event) => {
      if (event && event.stopPropagation) event.stopPropagation();
      if (handler) handler(event);
    };
    if (options.edit && !options.editing) {
      actions.push(button({ document, text: options.edit.label || "Edit", onClick: actionClick(options.edit.onEdit) }));
    }
    if (decision) {
      if (decision.state === "unresolved") {
        actions.push(button({ document, className: "btn--primary", text: decision.addressLabel || "Address", onClick: actionClick(decision.onAddress) }));
        actions.push(button({ document, text: decision.acknowledgeLabel || "Acknowledge", onClick: actionClick(decision.onAcknowledge) }));
      } else {
        statuses.push(badge({ document, variant: "success", text: decision.label || (decision.state === "addressed" ? "Addressed" : "Acknowledged") }));
        actions.push(button({ document, text: decision.reopenLabel || "Reopen", onClick: actionClick(decision.onReopen) }));
      }
    }
    const showCaptured = options.captured != null
      && (options.passage === "revised" || options.passage === "removed");
    const captured = node("span", { document, className: "review-comment-captured", content: showCaptured ? options.captured : null });
    captured.hidden = !showCaptured;
    if (options.capturedId) captured.dataset.reviewCaptured = String(options.capturedId);
    let body;
    if (options.editing) {
      const compose = commentCompose({ document, value: options.editing.value == null ? options.text : options.editing.value,
        cancelLabel: options.editing.cancelLabel, sendLabel: options.editing.saveLabel, disabled: options.editing.busy,
        onCancel: options.editing.onCancel, onSend: options.editing.onSave });
      const conflict = options.editing.conflict;
      if (conflict) {
        // DET-PAP-140: the anchor-conflict decision renders from the model like
        // everything else in the pane — an imperative append would be wiped by
        // the next re-render.
        compose.appendChild(snackbar({ document, text: conflict.text, kind: conflict.kind || "info" }));
        compose.appendChild(actionGroup({ document, actions: [
          button({ document, className: "btn--primary", text: conflict.reviseLabel || "Revise edit", disabled: conflict.busy, onClick: conflict.onRevise }),
          button({ document, text: conflict.applyLabel || "Apply anyway", disabled: conflict.busy, onClick: conflict.onApply }),
        ] }));
      }
      body = compose;
    } else {
      body = node("p", { document, content: options.text });
    }
    const tile = listTile({
      document,
      stacked: true,
      tagName: "div",
      interactive: true,
      onClick: options.onOpen,
      className: "review-comment",
      titleNode: options.number == null ? null : node("strong", { document, className: "review-number", content: String(options.number) }),
      status: statuses,
      content: [body, captured],
      detail: options.target,
      actions,
    });
    row.appendChild(tile);
    return row;
  }

  function commentCompose(options = {}) {
    const document = resolveDocument(options);
    const descriptors = options.sendActions;
    if (descriptors && (options.onSend || options.sendLabel)) throw new TypeError("sendActions excludes legacy send options");
    if (descriptors && (!Array.isArray(descriptors) || !descriptors.length || descriptors.some(a => !a.id || !a.label) || new Set(descriptors.map(a => a.id)).size !== descriptors.length)) throw new TypeError("sendActions requires distinct nonempty action IDs and labels");
    const rich = Boolean(options.rich);
    const toolbarActions = options.actionVariant === "toolbar";
    const fieldControl = rich
      ? node("div", {
          document,
          className: ["comment-compose__input", "field--integrated"],
          attributes: {
            contenteditable: options.disabled ? "false" : "true",
            role: "textbox",
            "aria-multiline": "true",
            ...(options.disabled ? { "aria-disabled": "true" } : { tabindex: "0" }),
            ...(options.label != null ? { "aria-label": options.label } : {}),
            ...(options.placeholder != null || options.label != null ? { placeholder: options.placeholder != null ? options.placeholder : options.label } : {}),
          },
          content: options.value ? String(options.value) : null,
        })
      : field({
          document,
          tagName: "textarea",
          variant: options.fieldVariant,
          rows: options.rows,
          maxLength: 16384,
          value: options.value,
          label: options.label,
          placeholder: options.placeholder,
        });
    const readValue = () => (typeof fieldControl.value === "string" ? fieldControl.value : (fieldControl.textContent || ""));
    const cancel = button({
      document,
      variant: toolbarActions ? "toolbar" : undefined,
      className: toolbarActions ? undefined : "btn--ghost",
      leadingSymbol: toolbarActions ? "close" : undefined,
      text: options.cancelLabel || "Cancel",
      attributes: { "data-act": "cancel" },
      onClick: options.onCancel,
    });
    const sends = descriptors ? descriptors.map(action => button({
      document,
      text: action.label,
      variant: toolbarActions ? "toolbar" : "primary",
      leadingSymbol: action.symbol || (toolbarActions ? "check" : undefined),
      disabled: Boolean(options.disabled || action.disabled),
      attributes: { "data-act": action.act || "send", ...(action.attributes || {}) },
      onClick: () => {
        const text = readValue();
        if (options.disabled || action.disabled || !text.trim()) return;
        if (action.onSend) action.onSend({ actionId: action.id, text });
      },
    })) : [button({
      document,
      type: "submit",
      variant: toolbarActions ? "toolbar" : undefined,
      className: toolbarActions ? undefined : "btn--primary",
      leadingSymbol: toolbarActions ? "check" : undefined,
      text: options.sendLabel || "Save",
      attributes: { "data-act": "send" },
    })];
    if (options.disabled && !descriptors) { fieldControl.disabled = true; cancel.disabled = true; sends[0].disabled = true; }
    const pickers = [];
    if (rich) {
      const skillPicker = node("div", {
        document,
        className: "composer-picker",
        attributes: { "data-comment-skill-picker": "", role: "listbox", "aria-label": options.skillPickerLabel || "Commands" },
      });
      skillPicker.hidden = true;
      const referencePicker = node("div", {
        document,
        className: "composer-picker",
        attributes: { "data-comment-reference-picker": "", role: "listbox", "aria-label": options.referencePickerLabel || "References" },
      });
      referencePicker.hidden = true;
      pickers.push(skillPicker, referencePicker);
    }
    const form = node("form", { document, className: ["received-comment-compose", "comment-compose"], content: [fieldControl, ...pickers, actionGroup({ document, actions: [cancel, ...sends] })] });
    form.addEventListener("submit", event => { event.preventDefault(); if (!descriptors && options.onSend) options.onSend(readValue()); });
    fieldControl.addEventListener("input", () => { if (options.onDraftChange) options.onDraftChange(readValue()); });
    if (options.autoGrow && !rich) {
      const grow = () => { fieldControl.style.height = "auto"; fieldControl.style.height = Math.min(Math.max(48, fieldControl.scrollHeight), 240) + "px"; fieldControl.style.overflowY = fieldControl.scrollHeight > 240 ? "auto" : "hidden"; };
      fieldControl.addEventListener("input", grow);
      setTimeout(grow, 0);
    }
    return form;
  }

  function reviewPane(options = {}) {
    const document = resolveDocument(options);
    if (options.compose != null) throw new TypeError("reviewPane has no compose form; new comments use the on-page box");
    const labels = options.labels || {};
    const count = badge({ document, text: options.count || "0 comments", variant: "info" });
    count.id = "review-count";
    const message = node("div", { document, className: "snackbar", attributes: { role: "status", "aria-live": "polite" }, content: options.message });
    message.id = "review-message";
    message.hidden = options.message == null;
    if (options.messageKind) message.dataset.kind = options.messageKind;
    const paneAction = (id, entry, variant, defaults) => {
      const control = button({ document, className: variant, text: (entry && entry.text) || defaults, onClick: entry && entry.onClick });
      control.id = id;
      control.hidden = !entry;
      if (entry && entry.disabled) control.disabled = true;
      return control;
    };
    const share = button({
      document,
      className: "btn--primary",
      text: labels.share || "Share comments",
      onClick: options.actions && options.actions.share && options.actions.share.onClick,
    });
    share.id = "review-share";
    share.hidden = !(options.actions && options.actions.share);
    share.disabled = !(options.actions && options.actions.share && options.actions.share.enabled);
    const pane = node("div", { document, id: "reviewpane", className: "reviewpanebar", content: [
      node("div", { document, className: "review-head", content: [
        node("div", { document, className: "review-head-row", content: [
          node("h2", { document, id: "review-heading", content: labels.heading || "YOUR REVIEW" }),
          count,
        ] }),
        node("strong", { document, id: "review-source-title", content: options.sourceTitle }),
        node("span", { document, id: "review-source-meta", className: "caption", content: options.sourceMeta }),
      ] }),
      node("div", { document, id: "review-list", className: "list", content: (() => {
        const comments = options.comments || [];
        if (!comments.length && options.empty != null) {
          return [listEmpty({ document, tagName: "div", className: "review-empty", text: options.empty })];
        }
        return comments.map((descriptor) => {
          if (!descriptor || typeof descriptor !== "object" || isNode(document, descriptor)) {
            throw new TypeError("reviewPane builds its own tiles from plain descriptors");
          }
          return reviewComment({ ...descriptor, document });
        });
      })() }),
      node("div", { document, id: "review-actions", content: [
        message,
        actionGroup({ document, actions: [
          paneAction("review-view-toggle", options.actions && options.actions.viewToggle, "btn--ghost", ""),
          paneAction("review-clone", options.actions && options.actions.clone, "", labels.clone || "Clone to address feedback"),
          share,
        ] }),
      ] }),
    ], attributes: options.attributes });
    if (options.hidden) pane.hidden = true;
    return pane;
  }

  function dragContainsFiles(event) {
    const types = event && event.dataTransfer && event.dataTransfer.types;
    if (!types) return false;
    if (typeof types.includes === "function") return types.includes("Files");
    if (typeof types.contains === "function") return types.contains("Files");
    return Array.from(types).indexOf("Files") >= 0;
  }

  // Plug-and-play composer controller (DET-PAP-268 / UT-PAP-462). The caller
  // supplies immutable state and domain callbacks; Signal alone owns the DOM,
  // interaction, ordering, drag/drop, reveal, and transient arrival feedback.
  function composer(options = {}) {
    const document = resolveDocument(options);
    const labels = options.labels || {};
    const callbackNames = new Set([
      "onDraftChange", "onModelChange", "onThinkingChange", "onSubmit", "onStop",
      "onPrepareModel",
      "onStartDictation", "onStopDictation", "onOpenAmbient", "onAddSource", "onOpenSource",
      "onRemoveSource", "onMoveSource", "onDropFiles", "onError",
    ]);
    const callbacks = options.callbacks || {};
    const sourceCallbacks = new Set(["onAddSource", "onOpenSource", "onRemoveSource", "onMoveSource", "onDropFiles"]);
    Object.keys(callbacks).forEach((name) => {
      if (!callbackNames.has(name) || typeof callbacks[name] !== "function") {
        throw new TypeError(`unsupported composer callback: ${name}`);
      }
    });
    const collator = new Intl.Collator(document.documentElement?.lang || undefined, { numeric: true, sensitivity: "base" });
    const listeners = [];
    const sourceListeners = [];
    let destroyed = false;
    let state = null;
    let dragSource = null;
    let dragDepth = 0;
    let arrivalFrame = null;
    let arrivalTimer = null;
    let arrivalVersion = 0;
    let capabilityGeneration = 0;

    function listen(target, type, handler, bucket = listeners) {
      target.addEventListener(type, handler);
      bucket.push(() => target.removeEventListener(type, handler));
    }
    function call(name, ...args) {
      if (sourceCallbacks.has(name) && !state.capabilities.context) return undefined;
      if (name === "onDropFiles" && !state.capabilities.fileDrop) return undefined;
      const handler = callbacks[name];
      if (!handler) return undefined;
      try { return handler(...args); }
      catch (error) {
        if (name !== "onError" && callbacks.onError) callbacks.onError(error);
        return undefined;
      }
    }
    function report(error) {
      if (callbacks.onError) callbacks.onError(error instanceof Error ? error : new Error(String(error)));
    }
    function scrollIndicator() {
      return node("span", { document, className: "composerbar__scroll-indicator", attributes: { "aria-hidden": "true" }, content: [
        node("span", { document, className: "composerbar__scroll-thumb" }),
      ] });
    }

    const hint = node("div", { document, id: "chat-drop-hint", attributes: { role: "status" }, content: [
      materialIcon({ document, symbol: "upload_file", size: 20 }),
      node("span", { document, content: labels.dropFiles || "Drop files to add them" }),
    ] });
    hint.hidden = true;
    const activityLabel = node("span", { document, id: "chatprogresslabel" });
    const activity = progress({ document, variant: "primary", className: "composerbar__activity", label: activityLabel, attributes: { id: "chatprogress" } });
    const modelPreparationStatus = node("span", { document, id: "local-model-prep-status", attributes: { role: "status", "aria-live": "polite" } });
    const modelPreparationAction = button({ document, text: labels.loadApprove || "Download", variant: "secondary", onClick: () => call("onPrepareModel") });
    modelPreparationAction.id = "local-model-prep-approve";
    const modelPreparation = node("div", { document, id: "local-model-prep", className: "composerbar__model-preparation", content: [modelPreparationStatus, modelPreparationAction] });
    modelPreparation.hidden = true;
    const skillpicker = node("div", { document, id: "skillpicker" });
    skillpicker.hidden = true;
    const referencepicker = node("div", { document, id: "referencepicker", attributes: { role: "listbox", "aria-label": labels.referencePicker || "" } });
    referencepicker.hidden = true;
    const parkedChips = node("div", { document, id: "chat-source-parking-chips", className: ["chat-source-chips", "composerbar__lane-items"], attributes: { "aria-label": labels.parkedSources || "Parking; unavailable to the model", "data-context-lane": "parking" } });
    const activeChips = node("div", { document, id: "chat-source-chips", className: ["chat-source-chips", "composerbar__lane-items"], attributes: { "aria-label": labels.availableSources || "In context; available to the model", "data-context-lane": "context" } });
    const parking = node("section", { document, id: "chat-source-parking", className: ["composerbar__lane", "composerbar__parking", "context-lane", "context-lane--parking"], attributes: { "aria-label": labels.parkedSources || "Parking; unavailable to the model", "data-context-zone": "parking", "data-context-kind": "parking" }, content: [node("div", { document, className: "composerbar__lane-scroller", content: [parkedChips, scrollIndicator()] })] });
    const count = node("span", { document, id: "chat-source-count", className: "visually-hidden" });
    const manage = iconButton({ document, symbol: "add", label: labels.manageSources || "Add source", title: labels.manageSources || "Add source", onClick: () => call("onAddSource") });
    manage.id = "chat-source-manage";
    manage.appendChild(count);
    const sources = node("div", { document, id: "chat-sources", className: ["chat-sources", "composerbar__sources", "composerbar__active-row"], content: [node("div", { document, className: "composerbar__lane-scroller", content: [activeChips, scrollIndicator()] })] });
    const context = node("section", { document, id: "composer-context", className: ["composerbar__lane", "composerbar__context", "context-lane", "context-lane--working"], attributes: { "aria-label": labels.availableSources || "In context; available to the model", "data-context-zone": "context", "data-context-kind": "working" }, content: [sources] });
    const capabilityNote = node("p", { document, id: "source-capability-note", attributes: { role: "status", "aria-live": "polite" } });
    const input = node("div", { document, id: "chatinput", className: ["composerbar__input", "composerbar__input--integrated"], attributes: { role: "textbox", "aria-multiline": "true", tabindex: "0", placeholder: labels.inputPlaceholder || "", "aria-label": labels.inputPlaceholder || "" } });
    const modelSlot = node("div", { document, className: "composerbar__model-slot", attributes: { "data-composer-model-slot": "" }, content: options.modelSlot ? [options.modelSlot] : [] });
    const controls = node("div", { document, id: "composer-controls", className: "openai-controls", content: [manage] });
    const preparing = node("span", { document, id: "dictation-preparing", attributes: { role: "status", "aria-live": "polite" }, content: labels.dictationPreparing || labels.preparing || "Preparing" });
    const mic = iconButton({ document, label: labels.mic || "Start dictation", title: labels.mic || "Start dictation", symbol: "mic", variant: "quiet", onClick: () => call(state && (state.dictation.opening || state.dictation.recording) ? "onStopDictation" : "onStartDictation") });
    mic.id = "chat-mic";
    // REQ-PAP-363 / DET-PAP-357: the ambient listening entry sits immediately before the microphone.
    const ambient = iconButton({ document, label: labels.ambient || "Open ambient listening", title: labels.ambient || "Open ambient listening", symbol: "hearing", variant: "quiet", onClick: () => { if (state && state.ambient.available && !state.ambient.disabled) call("onOpenAmbient"); } });
    ambient.id = "chat-ambient";
    const sendGlyph = materialIcon({ document, symbol: "keyboard_return" });
    const stopGlyph = materialIcon({ document, symbol: "stop" });
    const send = iconButton({ document, label: labels.send || "Send", title: labels.send || "Send", icon: sendGlyph, variant: "primary" });
    send.id = "chatsend";
    send.type = "submit";
    const rail = node("footer", { document, className: "composerbar__rail", attributes: { "aria-label": labels.modelSettings || "Model and message controls" }, content: [node("div", { document, className: "composerbar__rail-start", content: controls }), node("div", { document, id: "chat-actions", className: ["composerbar__actions", "composerbar__rail-end"], content: [preparing, ambient, mic, send] })] });
    const shell = node("section", { document, className: "composerbar__shell", attributes: { "aria-label": labels.inputPlaceholder || "Message composer" }, content: [context, modelPreparation, activity, node("div", { document, className: "composerbar__instruction", content: input }), rail] });
    const form = node("form", { document, id: "chatform", className: "composerbar", content: [hint, skillpicker, referencepicker, parking, shell, capabilityNote, modelSlot], attributes: options.attributes });

    function normalize(next) {
      const raw = next || {};
      // REQ-PAP-356 / DET-PAP-349: capabilities are shared presentation and
      // admission state; validate the complete update before changing live DOM.
      const capabilities = { context: true, fileDrop: true, mentions: true };
      if (raw.capabilities !== undefined) {
        if (!raw.capabilities || typeof raw.capabilities !== "object" || Array.isArray(raw.capabilities)) throw new TypeError("composer capabilities require an object");
        Object.entries(raw.capabilities).forEach(([key, value]) => {
          if (!Object.prototype.hasOwnProperty.call(capabilities, key) || typeof value !== "boolean") throw new TypeError("unsupported composer capability: " + key);
          capabilities[key] = value;
        });
        if (!Object.prototype.hasOwnProperty.call(raw.capabilities, "mentions")) {
          capabilities.mentions = capabilities.context;
        }
      }
      const rawDraft = raw.draft == null ? "" : String(raw.draft);
      const normalizedSources = (Array.isArray(raw.sources) ? raw.sources : []).map((source) => {
        if (!source || source.id == null || source.name == null || !["context", "parking"].includes(source.lane)) throw new TypeError("composer source requires id, name, and context or parking lane");
        return { id: String(source.id), name: String(source.name), kind: source.kind || "document", lane: source.lane, available: source.available !== false, warning: source.warning == null ? "" : String(source.warning), visual: source.visual || null };
      });
      if (!raw.activity || typeof raw.activity !== "object") throw new TypeError("composer activity requires active and label");
      // REQ-PAP-228 / UT-PAP-473: the ability to Stop is authoritative.
      const activityActive = Boolean(raw.busy) || Boolean(raw.activity.active);
      let activityLabel = raw.activity.label == null ? "" : String(raw.activity.label);
      if (raw.busy && !activityLabel.trim()) activityLabel = labels.preparing || "Preparing…";
      if (activityActive && !activityLabel.trim()) throw new TypeError("active composer activity requires a label");
      if (!raw.modelPreparation || typeof raw.modelPreparation !== "object") throw new TypeError("composer model preparation requires a complete projection");
      const preparationVisible = Boolean(raw.modelPreparation.visible);
      const preparationStatus = raw.modelPreparation.status == null ? "" : String(raw.modelPreparation.status);
      if (preparationVisible && !preparationStatus.trim()) throw new TypeError("visible model preparation requires a status");
      return {
        capabilities,
        draft: /[^\s\u00a0\u200b\u200c\u200d\ufeff]/u.test(rawDraft) ? rawDraft : "", disabled: Boolean(raw.disabled), busy: Boolean(raw.busy), submissionBlocked: Boolean(raw.submissionBlocked),
        activity: { active: activityActive, label: activityLabel }, capabilityNote: raw.capabilityNote == null ? "" : String(raw.capabilityNote),
        sourceCountLabel: raw.sourceCountLabel == null ? "" : String(raw.sourceCountLabel),
        modelPreparation: {
          visible: preparationVisible,
          status: preparationStatus,
          actionVisible: Boolean(raw.modelPreparation.actionVisible),
          actionDisabled: Boolean(raw.modelPreparation.actionDisabled),
        },
        dictation: {
          available: Boolean(raw.dictation && raw.dictation.available),
          preparing: Boolean(raw.dictation && raw.dictation.preparing),
          opening: Boolean(raw.dictation && raw.dictation.opening),
          recording: Boolean(raw.dictation && raw.dictation.recording),
        },
        ambient: {
          available: Boolean(raw.ambient && raw.ambient.available),
          disabled: Boolean(raw.ambient && raw.ambient.disabled),
          reason: raw.ambient && raw.ambient.reason ? String(raw.ambient.reason) : "",
        },
        sources: normalizedSources,
      };
    }
    function sourceIcon(kind) { return kind === "folder" || kind === "library_folder" ? "folder" : kind === "document" ? "description" : "draft"; }
    function sourceLabel(key, source, fallback) {
      const value = labels[key];
      return typeof value === "function" ? value(source) : (value || fallback);
    }
    function clearSourceListeners() { sourceListeners.splice(0).forEach((remove) => remove()); }
    function laneEmpty(lane) {
      return node("span", { document, className: "composerbar__lane-empty", content: lane === "context" ? (labels.emptyContext || "In context · add or move sources here") : (labels.emptyParking || "Parking · sources here are unavailable to the model") });
    }
    function reveal(sourceId) {
      if (sourceId == null) return;
      const version = ++arrivalVersion;
      const run = () => {
        if (destroyed || version !== arrivalVersion) return;
        arrivalFrame = null;
        // REQ-PAP-228 / IT-PAP-139: resolve after layout and scroll only the
        // source lane. IDs are data, never interpolated selector syntax.
        const chips = Array.from(form.querySelectorAll(".source-chip"));
        const chip = chips.find((item) => item.getAttribute("data-source-id") === String(sourceId));
        if (!chip) return;
        const lane = chip.closest(".composerbar__lane-items");
        if (!lane || !lane.clientWidth || !lane.clientHeight) return;
        const bounds = lane.getBoundingClientRect();
        const top = bounds.top + lane.clientTop;
        const left = bounds.left + lane.clientLeft;
        const bottom = top + lane.clientHeight;
        const right = left + lane.clientWidth;
        let box = chip.getBoundingClientRect();
        lane.scrollTop += box.top < top ? box.top - top : Math.max(0, box.bottom - bottom);
        lane.scrollLeft += box.left < left ? box.left - left : Math.max(0, box.right - right);
        updateOverflow(lane);
        box = chip.getBoundingClientRect();
        if (box.top < top - 1 || box.bottom > bottom + 1 || box.left < left - 1 || box.right > right + 1) return;
        clearTimeout(arrivalTimer);
        chips.forEach((item) => { delete item.dataset.recentlyAdded; });
        chip.dataset.recentlyAdded = "true";
        arrivalTimer = setTimeout(() => { delete chip.dataset.recentlyAdded; arrivalTimer = null; }, 900);
      };
      const view = document.defaultView;
      if (view && typeof view.requestAnimationFrame === "function") {
        if (arrivalFrame != null && view.cancelAnimationFrame) view.cancelAnimationFrame(arrivalFrame);
        arrivalFrame = view.requestAnimationFrame(run);
      } else run();
    }
    function adoptSources(result, sourceId, beforeDrop) {
      const generation = capabilityGeneration;
      return Promise.resolve(result).then((nextSources) => {
        if (destroyed || generation !== capabilityGeneration || !state.capabilities.context) return;
        if (Array.isArray(nextSources)) {
          const arriving = beforeDrop && nextSources.filter((source) => !beforeDrop.has(String(source.id))).at(-1);
          update({ ...state, sources: nextSources });
          reveal(beforeDrop ? arriving && arriving.id : sourceId);
        }
      }).catch((error) => { if (!destroyed && generation === capabilityGeneration && state.capabilities.context) report(error); });
    }
    function moveSource(sourceId, lane) { return adoptSources(call("onMoveSource", sourceId, lane), sourceId); }
    function renderSource(source) {
      const canOpen = source.available && ["folder", "disk_file", "document"].includes(source.kind) && Boolean(callbacks.onOpenSource);
      const removeLabel = sourceLabel("removeSource", source, `Remove ${source.name}`);
      const chip = badge({
        document, content: source.name, variant: source.lane === "parking" ? "info" : "outline", className: "source-chip",
        leading: { symbol: sourceIcon(source.kind), icon: source.visual || undefined, action: canOpen ? { label: sourceLabel("openSource", source, `Open ${source.name}`), onClick: (event) => { if (event && event.stopPropagation) event.stopPropagation(); call("onOpenSource", source.id); } } : null },
        action: callbacks.onRemoveSource ? { symbol: "close", danger: true, label: removeLabel, onClick: (event) => { if (event && event.stopPropagation) event.stopPropagation(); adoptSources(call("onRemoveSource", source.id), source.id); } } : null,
        tooltip: source.warning || null,
        attributes: { draggable: "true", tabindex: "0", "data-source-id": source.id, "data-source-lane": source.lane, "aria-grabbed": "false" },
      });
      const leading = chip.querySelector(".badge__action--leading");
      const trailing = chip.querySelector(".badge__action--danger");
      if (leading) leading.classList.add("source-chip-reveal");
      if (trailing) trailing.classList.add("source-chip-remove");
      if (!source.available) chip.classList.add("source--unavailable");
      if (source.warning) {
        chip.title = source.warning;
        const label = chip.querySelector(".badge__label");
        const warningId = `source-unavailable-chip-${source.id}`;
        if (label) label.appendChild(node("span", { document, id: warningId, className: "source-chip__warning", content: ` · ${source.warning}` }));
        if (trailing) {
          trailing.setAttribute("aria-describedby", warningId);
          trailing.setAttribute("data-action-tooltip", `${source.warning} · ${removeLabel}`);
          trailing.removeAttribute("title");
        }
      }
      listen(chip, "dblclick", (event) => {
        if (event.target && event.target.closest && event.target.closest("button")) return;
        moveSource(source.id, source.lane === "context" ? "parking" : "context");
      }, sourceListeners);
      listen(chip, "keydown", (event) => {
        if (!event || !["Enter", " "].includes(event.key)) return;
        if (event.target && event.target.closest && event.target.closest("button")) return;
        if (event.preventDefault) event.preventDefault();
        moveSource(source.id, source.lane === "context" ? "parking" : "context");
      }, sourceListeners);
      listen(chip, "dragstart", (event) => {
        dragSource = source;
        chip.setAttribute("aria-grabbed", "true");
        if (event.dataTransfer) { event.dataTransfer.effectAllowed = "move"; event.dataTransfer.setData("text/plain", source.id); }
      }, sourceListeners);
      listen(chip, "dragend", () => { dragSource = null; chip.setAttribute("aria-grabbed", "false"); [context, parking].forEach((lane) => lane.removeAttribute("data-drop-active")); }, sourceListeners);
      return chip;
    }
    function renderSources() {
      clearSourceListeners();
      if (!state.capabilities.context) {
        activeChips.replaceChildren(); parkedChips.replaceChildren();
        return;
      }
      const ordered = [...state.sources].sort((a, b) => collator.compare(a.name, b.name) || collator.compare(a.id, b.id));
      const active = ordered.filter((source) => source.lane === "context").map(renderSource);
      const parked = ordered.filter((source) => source.lane === "parking").map(renderSource);
      activeChips.replaceChildren(...(active.length ? active : [laneEmpty("context")]));
      parkedChips.replaceChildren(...(parked.length ? parked : [laneEmpty("parking")]));
      const view = document.defaultView;
      if (view && typeof view.requestAnimationFrame === "function") view.requestAnimationFrame(() => { updateOverflow(activeChips); updateOverflow(parkedChips); });
      else { updateOverflow(activeChips); updateOverflow(parkedChips); }
    }
    function updateOverflow(lane) {
      const overflowing = Number(lane.scrollHeight || 0) > Number(lane.clientHeight || 0) + 1;
      if (overflowing) lane.dataset.overflowing = "true";
      else delete lane.dataset.overflowing;
      const indicator = lane.nextElementSibling;
      if (!indicator || !indicator.style) return;
      const size = lane.scrollHeight ? Math.min(1, lane.clientHeight / lane.scrollHeight) : 1;
      const range = lane.scrollHeight - lane.clientHeight;
      indicator.style.setProperty("--context-scroll-size", String(size));
      indicator.style.setProperty("--context-scroll-progress", String(range > 0 ? lane.scrollTop / range : 0));
    }
    const STRUCTURED_BLOCK_TAGS = new Set(["ul", "ol", "blockquote", "h1", "h2", "h3", "h4", "h5", "h6", "pre", "table"]);
    const hasStructuredBlock = (target) => {
      if (!target) return false;
      for (const child of Array.from(target.childNodes || [])) {
        if (child && child.nodeType === 1) {
          if (STRUCTURED_BLOCK_TAGS.has(String(child.tagName || "").toLowerCase())) return true;
          if (hasStructuredBlock(child)) return true;
        }
      }
      return false;
    };
    function readInputDraft(target) {
      if (typeof target.value === "string") return target.value;
      const view = document.defaultView;
      if (view && view.PapyrusMarkdown && typeof view.PapyrusMarkdown.serializeComposerNode === "function") {
        return view.PapyrusMarkdown.serializeComposerNode(target);
      }
      const blocks = new Set(["div", "p", "li", "blockquote", "pre", "h1", "h2", "h3", "h4", "h5", "h6", "tr"]);
      const walk = (item) => {
        if (!item) return "";
        let out = "";
        let prevEmptyBlock = false;
        const kids = Array.from(item.childNodes || []);
        for (let i = 0; i < kids.length; i++) {
          const child = kids[i];
          if (child.nodeType === 3) {
            out += String(child.nodeValue ?? child.data ?? "").replace(/\r\n?|\u2028|\u2029/g, "\n");
            prevEmptyBlock = false;
          } else if (child.nodeType === 1) {
            const tag = String(child.tagName || "").toLowerCase();
            if (tag === "br") {
              const owner = String(item.tagName || "").toLowerCase();
              if (!(i === kids.length - 1 && blocks.has(owner) && out !== "")) out += "\n";
            } else if (blocks.has(tag)) {
              if (out && (!out.endsWith("\n") || prevEmptyBlock)) out += "\n";
              const inner = walk(child);
              if (!inner && child.childNodes && child.childNodes.length === 1 && String(child.childNodes[0].tagName || "").toLowerCase() === "br") {
                prevEmptyBlock = true;
              } else {
                out += inner;
                prevEmptyBlock = false;
              }
            } else {
              if ((tag === "ul" || tag === "ol" || tag === "table") && out && (!out.endsWith("\n") || prevEmptyBlock)) out += "\n";
              out += walk(child);
              prevEmptyBlock = false;
            }
          }
        }
        return out;
      };
      return walk(target);
    }
    function setEmptyCaret() {
      if (document.activeElement !== input || typeof document.createRange !== "function" || typeof document.getSelection !== "function") return;
      const selection = document.getSelection();
      if (!selection) return;
      const range = document.createRange();
      range.selectNodeContents(input);
      range.collapse(true);
      selection.removeAllRanges();
      selection.addRange(range);
    }
    function update(nextData) {
      if (destroyed) throw new TypeError("composer controller is destroyed");
      const nextState = normalize(nextData);
      const draftChanged = !state || nextState.draft !== state.draft;
      const sourceFields = ["id", "name", "kind", "lane", "available", "warning", "visual"];
      const capabilitiesChanged = !state || nextState.capabilities.context !== state.capabilities.context || nextState.capabilities.fileDrop !== state.capabilities.fileDrop || nextState.capabilities.mentions !== state.capabilities.mentions;
      const sourcesChanged = capabilitiesChanged || nextState.sources.length !== state.sources.length || nextState.sources.some((source, index) => sourceFields.some((key) => source[key] !== state.sources[index][key]));
      state = nextState;
      if (capabilitiesChanged) {
        capabilityGeneration++; arrivalVersion++;
        if (arrivalFrame != null && document.defaultView.cancelAnimationFrame) document.defaultView.cancelAnimationFrame(arrivalFrame);
        arrivalFrame = null; if (arrivalTimer != null) clearTimeout(arrivalTimer); arrivalTimer = null;
        dragSource = null; dragDepth = 0; hint.hidden = true;
        [context, parking].forEach(lane => lane.removeAttribute("data-drop-active"));
        form.querySelectorAll(".source-chip").forEach(chip => { delete chip.dataset.recentlyAdded; });
      }
      context.hidden = parking.hidden = manage.hidden = !state.capabilities.context;
      if (!state.capabilities.mentions) { referencepicker.hidden = true; referencepicker.replaceChildren(); }
      if (draftChanged && readInputDraft(input) !== state.draft) {
        if (typeof input.value === "string") input.value = state.draft;
        else input.textContent = state.draft;
      }
      const busyInputAvailable = state.busy;
      input.contentEditable = String(!state.disabled || busyInputAvailable);
      input.setAttribute("aria-disabled", String(state.disabled && !busyInputAvailable));
      const currentDraft = readInputDraft(input);
      const structured = hasStructuredBlock(input);
      input.dataset.inputEmpty = String(!currentDraft && !structured);
      if (!currentDraft && !structured) setEmptyCaret();
      manage.disabled = !state.capabilities.context || state.disabled || !callbacks.onAddSource;
      send.disabled = state.busy ? false : (state.disabled || state.submissionBlocked || !state.draft.trim());
      send.setAttribute("aria-label", state.busy ? (labels.stop || "Stop") : (labels.send || "Send"));
      send.title = state.busy ? (labels.stop || "Stop") : (labels.send || "Send");
      const actionGlyph = state.busy ? stopGlyph : sendGlyph;
      if (send.firstChild !== actionGlyph || send.childNodes.length !== 1) send.replaceChildren(actionGlyph);
      mic.hidden = !state.dictation.available;
      mic.disabled = (state.disabled && !state.busy) || state.dictation.preparing;
      const recording = state.dictation.available && !state.dictation.preparing && state.dictation.recording;
      const opening = state.dictation.available && !state.dictation.preparing && !recording && state.dictation.opening;
      const dictationActive = opening || recording;
      mic.setAttribute("aria-pressed", String(dictationActive));
      mic.classList.toggle("mic-opening", opening);
      mic.classList.toggle("mic-recording", recording);
      mic.setAttribute("aria-label", dictationActive ? (labels.micStop || labels.stopDictation || "Stop dictation") : (labels.mic || "Start dictation"));
      mic.title = dictationActive ? (labels.micStop || labels.stopDictation || "Stop dictation") : (labels.mic || "Start dictation");
      preparing.hidden = !state.dictation.preparing;
      ambient.hidden = !state.ambient.available;
      ambient.disabled = state.ambient.disabled;
      const ambientLabel = state.ambient.disabled && state.ambient.reason ? state.ambient.reason : (labels.ambient || "Open ambient listening");
      ambient.setAttribute("aria-label", ambientLabel);
      ambient.title = ambientLabel;
      if (activity.hidden !== !state.activity.active) activity.hidden = !state.activity.active;
      if (activityLabel.textContent !== state.activity.label) activityLabel.textContent = state.activity.label;
      modelPreparation.hidden = !state.modelPreparation.visible;
      modelPreparationStatus.textContent = state.modelPreparation.visible ? state.modelPreparation.status : "";
      modelPreparationAction.hidden = !state.modelPreparation.visible || !state.modelPreparation.actionVisible;
      modelPreparationAction.disabled = state.disabled || state.modelPreparation.actionDisabled || !callbacks.onPrepareModel;
      capabilityNote.textContent = state.capabilities.context ? state.capabilityNote : "";
      capabilityNote.hidden = !state.capabilities.context || !state.capabilityNote;
      count.textContent = state.sourceCountLabel || String(state.sources.length);
      // Draft and streamed status projections must not replace a flashing pill.
      if (sourcesChanged) renderSources();
      return controller;
    }
    function laneForEvent(event) { return event.currentTarget.getAttribute("data-context-zone"); }
    ["dragenter", "dragover", "drop"].forEach(type => listen(form, type, event => {
      if (!dragContainsFiles(event) || (state.capabilities.context && state.capabilities.fileDrop)) return;
      event.preventDefault(); if (event.stopPropagation) event.stopPropagation();
      if (event.dataTransfer) event.dataTransfer.dropEffect = "none";
    }));
    [context, parking].forEach((lane) => {
      listen(lane, "dragenter", (event) => {
        if (!state.capabilities.context || (!dragSource && (!state.capabilities.fileDrop || !dragContainsFiles(event)))) return;
        event.preventDefault(); dragDepth += 1; lane.dataset.dropActive = "true";
      });
      listen(lane, "dragover", (event) => {
        if (!state.capabilities.context || (!dragSource && (!state.capabilities.fileDrop || !dragContainsFiles(event)))) return;
        event.preventDefault(); if (event.dataTransfer) event.dataTransfer.dropEffect = dragSource ? "move" : "copy";
      });
      listen(lane, "dragleave", () => { dragDepth = Math.max(0, dragDepth - 1); if (!dragDepth) lane.removeAttribute("data-drop-active"); });
      listen(lane, "drop", (event) => {
        if (!state.capabilities.context || (!dragSource && (!state.capabilities.fileDrop || !dragContainsFiles(event)))) return;
        event.preventDefault(); if (event.stopPropagation) event.stopPropagation();
        dragDepth = 0; [context, parking].forEach((item) => item.removeAttribute("data-drop-active"));
        const targetLane = laneForEvent(event);
        if (dragSource) { const moving = dragSource; dragSource = null; moveSource(moving.id, targetLane); return; }
        const raw = event.dataTransfer && event.dataTransfer.files;
        const files = raw && typeof raw.length === "number" ? Array.from(raw) : [];
        if (files.length) {
          const beforeDrop = new Set(state.sources.map((source) => source.id));
          adoptSources(call("onDropFiles", files, targetLane), null, beforeDrop);
        }
      });
    });
    [activeChips, parkedChips].forEach((lane) => listen(lane, "scroll", () => updateOverflow(lane)));
    listen(input, "input", () => {
      const rawDraft = readInputDraft(input);
      const draft = /[^\s\u00a0\u200b\u200c\u200d\ufeff]/u.test(rawDraft) ? rawDraft : "";
      const structured = hasStructuredBlock(input);
      if (!draft && !structured && input.childNodes.length) input.replaceChildren();
      state = { ...state, draft };
      input.dataset.inputEmpty = String(!draft && !structured);
      if (!draft && !structured) setEmptyCaret();
      send.disabled = state.busy ? false : (state.disabled || state.submissionBlocked || !state.draft.trim());
      call("onDraftChange", draft);
    });
    listen(form, "submit", (event) => {
      if (event.preventDefault) event.preventDefault();
      if (state.busy) {
        if (event.submitter === send) call("onStop");
        return;
      }
      const submitted = readInputDraft(input);
      if (!state.disabled && !state.submissionBlocked && submitted.trim()) call("onSubmit", submitted);
    });
    const controller = {
      element: form,
      modelSlot,
      update,
      focus() { if (!destroyed) input.focus(); },
      destroy() {
        if (destroyed) return;
        destroyed = true;
        arrivalVersion++;
        if (arrivalFrame != null && document.defaultView.cancelAnimationFrame) document.defaultView.cancelAnimationFrame(arrivalFrame);
        clearTimeout(arrivalTimer);
        form.querySelectorAll(".source-chip").forEach((chip) => { delete chip.dataset.recentlyAdded; });
        clearSourceListeners(); listeners.splice(0).forEach((remove) => remove());
      },
    };
    update(options.data || {});
    return controller;
  }

  // The chat surface (DET-PAP-268, issue #617): tools row, status lines, a
  // caller-supplied log mount, follow hint, optional composer and review mounts.
  function chatPaneChrome(options = {}) {
    const document = resolveDocument(options);
    if (options.comments?.visible !== undefined && typeof options.comments.visible !== "boolean") {
      throw new TypeError("chatPane comments.visible must be a boolean");
    }
    if (options.editing?.visible !== undefined && typeof options.editing.visible !== "boolean") {
      throw new TypeError("chatPane editing.visible must be a boolean");
    }
    const labels = options.labels || {};
    // REQ-PAP-356 / DET-PAP-349 (issue #1462): one optional owner action in the
    // tools row, validated before any chrome is built.
    const actionData = chatPaneAction(options.action);
    // REQ-PAP-228 / DET-PAP-268: the complete Badge is pane data, not a
    // placeholder that feature code must repair after every chrome refresh.
    const selfStyleData = options.selfStyled;
    const selfStyled = badge({
      document, variant: "outline",
      text: selfStyleData == null ? "" : typeof selfStyleData === "object" ? selfStyleData.text : String(selfStyleData),
      action: selfStyleData && typeof selfStyleData === "object" ? selfStyleData.action : null,
    });
    selfStyled.id = "selfstyled-badge";
    selfStyled.hidden = options.selfStyled == null;
    const comments = switchControl({
      document,
      label: labels.comments || "Comments",
      checked: Boolean(options.comments && options.comments.checked),
      disabled: !(options.comments && options.comments.enabled),
      attributes: {
        id: "comments-toggle",
        ...(options.comments && options.comments.title ? { title: options.comments.title } : {}),
      },
      onChange: options.comments && options.comments.onChange,
      className: "comments-switch",
    });
    comments.hidden = options.comments?.visible === false;
    // REQ-PAP-385 / DET-PAP-382 (issue #1484): Recipient view beside Comments,
    // with the count of parts recipients can fill in while it is on, as a status line.
    const readerView = switchControl({
      document,
      label: labels.readerView || "Recipient view",
      checked: Boolean(options.readerView && options.readerView.checked),
      disabled: !(options.readerView && options.readerView.enabled),
      attributes: { id: "reader-view-toggle" },
      onChange: options.readerView && options.readerView.onChange,
      className: "reader-view-switch",
    });
    readerView.hidden = !(options.readerView && options.readerView.visible);
    // REQ-PAP-380 / DET-PAP-378 (issue #1482): Editing sits immediately
    // before Comments and is shown only when the caller projects it.
    const editing = switchControl({
      document,
      label: labels.editing || "Editing",
      checked: Boolean(options.editing && options.editing.checked),
      disabled: !(options.editing && options.editing.enabled),
      attributes: {
        id: "editing-toggle",
        ...(options.editing && options.editing.title ? { title: options.editing.title } : {}),
      },
      onChange: options.editing && options.editing.onChange,
      className: "editing-switch",
    });
    editing.hidden = !options.editing || options.editing.visible === false;
    const modes = node("div", { document, className: "chatpane__modes", content: [editing, comments, readerView] });
    modes.hidden = editing.hidden && comments.hidden && readerView.hidden;
    const statusLine = (id, text) => {
      const line = node("p", {
        document,
        id,
        className: "chatpane__status",
        content: text == null ? "" : String(text),
        attributes: { role: "status", "aria-live": "polite" },
      });
      line.hidden = text == null;
      return line;
    };
    // The count is a quiet status line under the switches, so Recipient view and
    // Comments always share one row in the narrow pane.
    const readerData = options.readerView;
    const readerCount = statusLine("reader-open-count",
      readerData && readerData.visible && readerData.checked && readerData.count ? readerData.count : null);
    const action = actionData ? iconButton({
      document,
      variant: "quiet",
      symbol: actionData.symbol,
      label: actionData.label,
      tooltip: true,
      disabled: actionData.disabled,
      onClick: actionData.onClick,
      attributes: { id: "chat-tools-action" },
    }) : null;
    return [
      node("div", { document, id: "chat-tools", className: "chatpane__tools", content: [
        node("h2", { document, content: labels.heading || "DIALOG" }), selfStyled, modes, action,
      ].filter((item) => item != null) }),
      readerCount,
      statusLine("dictation-status", options.dictationStatus),
    ];
  }
  // REQ-PAP-356 / DET-PAP-349 (issue #1462): `action` is null/omitted, or
  // exactly {label, onClick, symbol?, disabled?}; anything else is refused.
  function chatPaneAction(value) {
    if (value == null) return null;
    if (typeof value !== "object" || Array.isArray(value)) throw new TypeError("chatPane action must be an object");
    if (typeof value.label !== "string" || !value.label.trim()) throw new TypeError("chatPane action label is required");
    if (typeof value.onClick !== "function") throw new TypeError("chatPane action onClick must be a function");
    if (value.symbol !== undefined && (typeof value.symbol !== "string" || !value.symbol.trim())) throw new TypeError("chatPane action symbol must be a Material Symbol name");
    if (value.disabled !== undefined && typeof value.disabled !== "boolean") throw new TypeError("chatPane action disabled must be a boolean");
    return { label: value.label, onClick: value.onClick, symbol: value.symbol || "delete", disabled: value.disabled === true };
  }
  const chatPaneBindings = new WeakMap();
  function chatPane(options = {}) {
    const document = resolveDocument(options);
    const labels = options.labels || {};
    const chrome = chatPaneChrome(options);
    const logEl = options.logMount || node("div", { document, id: "chatlog", className: "chatpane__log", content: options.log });
    logEl.id = "chatlog";
    logEl.classList.add("chatpane__log");
    const suppliedHint = options.followHintMount || null;
    if (suppliedHint != null && !isNode(document, suppliedHint)) {
      throw new TypeError("chatPane followHintMount must be a Node");
    }
    const hint = suppliedHint || button({
      document,
      text: labels.moreBelow || "New messages",
      variant: "primary",
      className: "chat-follow-hint",
      attributes: { id: "chat-follow-hint" },
    });
    if (suppliedHint) {
      button.configure(hint, { text: labels.moreBelow || "New messages", variant: "primary" });
      hint.id = "chat-follow-hint";
      hint.classList.add("chat-follow-hint");
    } else {
      hint.hidden = options.followHint !== true;
    }
    const composerValue = Object.prototype.hasOwnProperty.call(options, "composer")
      ? options.composer
      : composer({
        document,
        labels,
        data: {
          draft: "", disabled: false, busy: false, activity: { active: false, label: "" }, capabilityNote: "",
          modelPreparation: { visible: false, status: "", actionVisible: false, actionDisabled: false },
          model: { value: "", options: [], disabled: true },
          thinking: { value: "", options: [], disabled: true },
          dictation: { available: false, preparing: false, opening: false, recording: false },
          ambient: { available: false, disabled: false, reason: "" },
          sources: [],
        },
      });
    const composerEl = composerValue && composerValue.element ? composerValue.element : composerValue;
    if (composerEl != null && !isNode(document, composerEl)) {
      throw new TypeError("chatPane composer must be a Node");
    }
    const reviewEl = options.reviewMount || null;
    if (reviewEl != null && !isNode(document, reviewEl)) {
      throw new TypeError("chatPane reviewMount must be a Node");
    }
    const questionEl = options.questionMount || null;
    if (questionEl != null && !isNode(document, questionEl)) {
      throw new TypeError("chatPane questionMount must be a Node");
    }
    const pane = node("aside", { document, id: "chatpane", className: "chatpane", content: [
      ...chrome,
      node("div", { document, className: "chatlog-frame", content: [logEl, hint] }),
      questionEl,
      composerEl,
      reviewEl,
    ].filter((item) => item != null), attributes: options.attributes });
    chatPaneBindings.set(pane, { chrome, hint });
    return pane;
  }
  // REQ-PAP-228 / DET-PAP-268: keeping a node is not enough if reparenting
  // cancels its animation. Durable mounts remain connected during updates.
  chatPane.configure = function configureChatPane(pane, projection = {}) {
    const binding = chatPaneBindings.get(pane);
    if (!binding) throw new TypeError("chatPane.configure requires a library-created pane");
    for (const key of ["logMount", "followHintMount", "questionMount", "composer", "reviewMount", "log", "attributes"]) {
      if (Object.prototype.hasOwnProperty.call(projection, key)) throw new TypeError(`chatPane ${key} is creation-only`);
    }
    const chrome = chatPaneChrome({ ...projection, document: pane.ownerDocument });
    binding.chrome.forEach((previous, index) => previous.replaceWith(chrome[index]));
    binding.chrome = chrome;
    button.configure(binding.hint, { text: (projection.labels && projection.labels.moreBelow) || "New messages", variant: "primary" });
    return pane;
  };

  // REQ-PAP-459 / DET-PAP-482 (issue #2186): stepped clarifying-question prompt
  // docked above the chat composer. Composes Signal card, badge, field,
  // actionGroup, button, and Material icons with button option rows.
  function questionPrompt(options = {}) {
    const document = resolveDocument(options);
    const rawQuestions = Array.isArray(options.questions) ? options.questions : null;
    if (!rawQuestions || rawQuestions.length === 0) {
      throw new TypeError("questionPrompt questions must be a non-empty array");
    }
    const questions = rawQuestions.map((item, index) => {
      if (!item || typeof item !== "object") {
        throw new TypeError(`questionPrompt question ${index + 1} must be an object`);
      }
      const id = typeof item.id === "string" && item.id.trim() ? item.id.trim() : `q${index + 1}`;
      const question = typeof item.question === "string" ? item.question.trim() : "";
      if (!question) throw new TypeError(`questionPrompt question ${index + 1} text is required`);
      const header = typeof item.header === "string" && item.header.trim() ? item.header.trim() : "";
      const multiSelect = Boolean(item.multi_select);
      const rawOptions = Array.isArray(item.options) ? item.options : null;
      if (!rawOptions || rawOptions.length === 0) {
        throw new TypeError(`questionPrompt question ${index + 1} options must be a non-empty array`);
      }
      const opts = rawOptions.map((opt, optIndex) => {
        if (!opt || typeof opt !== "object") {
          throw new TypeError(`questionPrompt option ${optIndex + 1} must be an object`);
        }
        const labelText = typeof opt.label === "string" ? opt.label.trim() : "";
        if (!labelText) throw new TypeError(`questionPrompt option ${optIndex + 1} label is required`);
        const description = typeof opt.description === "string" && opt.description.trim() ? opt.description.trim() : "";
        return { label: labelText, description, recommended: Boolean(opt.recommended) };
      });
      return { id, header, question, multi_select: multiSelect, options: opts };
    });

    const labels = options.labels || {};
    function textFor(key, fallback, params = null) {
      if (typeof labels[key] === "function") {
        return String(labels[key](params || {}) || "");
      }
      let value = typeof labels[key] === "string" && labels[key] ? labels[key] : fallback;
      if (params) {
        for (const [name, replacement] of Object.entries(params)) {
          value = value.replaceAll(`{${name}}`, String(replacement));
        }
      }
      return value;
    }

    const entries = new Map();
    const initialEntries = options.initialDraft && typeof options.initialDraft.entries === "object"
      ? options.initialDraft.entries
      : null;
    for (const q of questions) {
      const saved = initialEntries && initialEntries[q.id];
      const optionSet = new Set(q.options.map((o) => o.label));
      const selected = saved && Array.isArray(saved.selected)
        ? saved.selected.filter((s) => typeof s === "string" && optionSet.has(s))
        : [];
      entries.set(q.id, {
        selected: q.multi_select ? selected : selected.slice(0, 1),
        otherSelected: Boolean(saved && saved.otherSelected),
        otherText: saved && typeof saved.otherText === "string" ? saved.otherText : "",
        skipped: Boolean(saved && saved.skipped),
      });
    }
    let stepIndex = Number.isInteger(options.initialDraft?.stepIndex)
      ? Math.max(0, Math.min(questions.length - 1, options.initialDraft.stepIndex))
      : 0;
    let submitting = false;
    let destroyed = false;
    let errorMessage = "";
    let primaryBtnEl = null;
    let skipBtnEl = null;
    let backBtnEl = null;
    let skipAllBtnEl = null;
    let otherInputEl = null;
    let errorEl = null;

    const element = node("section", {
      document,
      className: ["question-prompt", "card", "card--raised", ...classes(options.className)],
      attributes: {
        "aria-label": textFor("regionLabel", "Clarifying questions"),
        "data-question-prompt": "",
        ...(options.attributes || {}),
      },
    });

    function snapshot() {
      const outEntries = {};
      for (const q of questions) {
        const entry = entries.get(q.id);
        outEntries[q.id] = {
          selected: [...entry.selected],
          otherSelected: entry.otherSelected,
          otherText: entry.otherText,
          skipped: entry.skipped,
        };
      }
      return { stepIndex, entries: outEntries };
    }

    function notifyDraft() {
      if (!destroyed && typeof options.onDraftChange === "function") {
        options.onDraftChange(snapshot());
      }
    }

    function canAdvance(q, entry) {
      return entry.skipped
        || entry.selected.length > 0
        || (entry.otherSelected && entry.otherText.trim().length > 0);
    }

    function buildAnswers() {
      return questions.map((q) => {
        const entry = entries.get(q.id);
        const trimmedOther = entry.otherSelected ? entry.otherText.trim() : "";
        if (entry.skipped) {
          return { id: q.id, selected: [], other: null, skipped: true };
        }
        return {
          id: q.id,
          selected: [...entry.selected],
          other: trimmedOther || null,
          skipped: false,
        };
      });
    }

    function syncControlStates() {
      const q = questions[stepIndex];
      const entry = entries.get(q.id);
      if (primaryBtnEl) {
        const isLast = stepIndex === questions.length - 1;
        primaryBtnEl.disabled = submitting || !canAdvance(q, entry);
        primaryBtnEl.textContent = submitting
          ? textFor("submitting", "Sending…")
          : isLast
            ? (questions.length === 1 ? textFor("submitOne", "Send answer") : textFor("submitMany", "Send answers"))
            : textFor("next", "Next");
      }
      if (skipBtnEl) skipBtnEl.disabled = submitting;
      if (backBtnEl) backBtnEl.disabled = submitting;
      if (skipAllBtnEl) skipAllBtnEl.disabled = submitting;
      if (otherInputEl) otherInputEl.disabled = submitting;
      for (const optBtn of element.querySelectorAll(".question-prompt__option")) {
        optBtn.disabled = submitting;
      }
      if (errorEl) {
        errorEl.textContent = errorMessage;
        errorEl.hidden = !errorMessage;
      }
    }

    function submitCurrent() {
      if (destroyed || submitting) return;
      const q = questions[stepIndex];
      const entry = entries.get(q.id);
      if (!canAdvance(q, entry)) return;
      entry.skipped = false;
      errorMessage = "";
      if (stepIndex < questions.length - 1) {
        stepIndex += 1;
        notifyDraft();
        render(false);
        return;
      }
      if (typeof options.onSubmit === "function") {
        options.onSubmit(buildAnswers());
      }
    }

    function render(focusOther = false) {
      if (destroyed) return;
      const q = questions[stepIndex];
      const entry = entries.get(q.id);
      const isLast = stepIndex === questions.length - 1;
      const role = q.multi_select ? "checkbox" : "radio";
      const children = [];

      const titleChildren = [];
      if (q.header) {
        titleChildren.push(node("strong", {
          document,
          className: "question-prompt__heading",
          content: q.header,
          attributes: { "data-question-header": "" },
        }));
      }
      if (questions.length > 1) {
        titleChildren.push(badge({
          document,
          text: textFor("stepProgress", "Question {current} of {total}", {
            current: stepIndex + 1,
            total: questions.length,
          }),
          variant: "info",
          attributes: { "data-question-step": "" },
        }));
      }
      skipAllBtnEl = questions.length > 1
        ? button({
          document,
          text: textFor("skipAll", "Skip all"),
          variant: "quiet",
          className: "question-prompt__skip-all",
          disabled: submitting,
          attributes: { "data-question-skip-all": "" },
          onClick: () => {
            if (destroyed || submitting) return;
            errorMessage = "";
            if (typeof options.onSkipAll === "function") options.onSkipAll();
          },
        })
        : null;
      if (titleChildren.length > 0 || skipAllBtnEl) {
        children.push(node("div", {
          document,
          className: "question-prompt__header",
          content: [
            node("div", { document, className: "question-prompt__title-wrap", content: titleChildren }),
            skipAllBtnEl,
          ].filter(Boolean),
        }));
      }

      const stemChildren = [
        node("p", {
          document,
          className: "question-prompt__stem",
          content: q.question,
          attributes: { "data-question-stem": "" },
        }),
      ];
      if (q.multi_select) {
        stemChildren.push(node("p", {
          document,
          className: "question-prompt__hint caption",
          content: textFor("multiHint", "Select one or more"),
          attributes: { "data-question-multi-hint": "" },
        }));
      }
      children.push(node("div", {
        document,
        className: "question-prompt__question",
        content: stemChildren,
      }));

      const optionNodes = [];
      const optionButtons = [];
      for (const opt of q.options) {
        const checked = entry.selected.includes(opt.label);
        const rowTop = [
          node("span", { document, className: "question-prompt__option-label", content: opt.label }),
        ];
        if (opt.recommended) {
          rowTop.push(badge({
            document,
            text: textFor("recommended", "Recommended"),
            variant: "info",
            attributes: { "data-question-recommended": "" },
          }));
        }
        const bodyParts = [
          node("span", { document, className: "question-prompt__option-row", content: rowTop }),
        ];
        if (opt.description) {
          bodyParts.push(node("span", {
            document,
            className: "question-prompt__option-desc",
            content: opt.description,
          }));
        }
        const btn = node("button", {
          document,
          className: "question-prompt__option",
          attributes: {
            type: "button",
            role,
            "aria-checked": checked ? "true" : "false",
            "data-question-option": opt.label,
          },
          content: [
            materialIcon({ document, symbol: checked ? "check_circle" : "radio_button_unchecked", size: 18 }),
            node("span", { document, className: "question-prompt__option-body", content: bodyParts }),
          ],
        });
        btn.disabled = submitting;
        btn.addEventListener("click", () => {
          if (destroyed || submitting) return;
          errorMessage = "";
          entry.skipped = false;
          if (q.multi_select) {
            const idx = entry.selected.indexOf(opt.label);
            if (idx >= 0) entry.selected.splice(idx, 1);
            else entry.selected.push(opt.label);
          } else {
            entry.selected = [opt.label];
            entry.otherSelected = false;
          }
          notifyDraft();
          render(false);
        });
        optionButtons.push(btn);
        optionNodes.push(btn);
      }

      const otherBtn = node("button", {
        document,
        className: "question-prompt__option question-prompt__option--other",
        attributes: {
          type: "button",
          role,
          "aria-checked": entry.otherSelected ? "true" : "false",
          "data-question-other-toggle": "",
        },
        content: [
          materialIcon({ document, symbol: entry.otherSelected ? "check_circle" : "radio_button_unchecked", size: 18 }),
          node("span", {
            document,
            className: "question-prompt__option-body",
            content: node("span", {
              document,
              className: "question-prompt__option-row",
              content: node("span", {
                document,
                className: "question-prompt__option-label",
                content: textFor("other", "Other"),
              }),
            }),
          }),
        ],
      });
      otherBtn.disabled = submitting;
      otherBtn.addEventListener("click", () => {
        if (destroyed || submitting) return;
        errorMessage = "";
        entry.skipped = false;
        if (q.multi_select) {
          entry.otherSelected = !entry.otherSelected;
        } else {
          entry.selected = [];
          entry.otherSelected = true;
        }
        notifyDraft();
        render(entry.otherSelected);
      });
      optionButtons.push(otherBtn);
      optionNodes.push(otherBtn);

      const optionsGroup = node("div", {
        document,
        className: "question-prompt__options",
        attributes: {
          role: q.multi_select ? "group" : "radiogroup",
          "aria-label": q.question,
        },
        content: optionNodes,
      });
      optionsGroup.addEventListener("keydown", (event) => {
        if (destroyed || submitting) return;
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        const idx = optionButtons.indexOf(document.activeElement);
        if (idx < 0) return;
        event.preventDefault();
        const delta = event.key === "ArrowDown" ? 1 : -1;
        const next = (idx + delta + optionButtons.length) % optionButtons.length;
        optionButtons[next]?.focus?.();
      });
      children.push(optionsGroup);

      if (entry.otherSelected) {
        otherInputEl = field({
          document,
          label: textFor("other", "Other"),
          placeholder: textFor("otherPlaceholder", "Type your own answer…"),
          value: entry.otherText,
          disabled: submitting,
          attributes: { "data-question-other-input": "" },
          onInput: (event) => {
            if (destroyed || submitting) return;
            errorMessage = "";
            entry.skipped = false;
            entry.otherText = String(event.target?.value ?? otherInputEl.value ?? "");
            notifyDraft();
            syncControlStates();
          },
        });
        otherInputEl.addEventListener("keydown", (event) => {
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            submitCurrent();
          }
        });
        children.push(node("div", {
          document,
          className: "question-prompt__other",
          content: otherInputEl,
        }));
      } else {
        otherInputEl = null;
      }

      errorEl = node("p", {
        document,
        className: "question-prompt__error",
        content: errorMessage,
        attributes: { role: "alert", "data-question-error": "" },
      });
      errorEl.hidden = !errorMessage;
      children.push(errorEl);

      backBtnEl = stepIndex > 0
        ? button({
          document,
          variant: "quiet",
          leadingSymbol: "chevron_left",
          text: textFor("back", "Back"),
          disabled: submitting,
          attributes: { "data-question-back": "" },
          onClick: () => {
            if (destroyed || submitting || stepIndex <= 0) return;
            errorMessage = "";
            stepIndex -= 1;
            notifyDraft();
            render(false);
          },
        })
        : null;

      skipBtnEl = button({
        document,
        variant: "quiet",
        text: textFor("skip", "Skip"),
        disabled: submitting,
        attributes: { "data-question-skip": "" },
        onClick: () => {
          if (destroyed || submitting) return;
          errorMessage = "";
          if (questions.length === 1) {
            if (typeof options.onSkipAll === "function") options.onSkipAll();
            return;
          }
          entry.skipped = true;
          entry.selected = [];
          entry.otherSelected = false;
          entry.otherText = "";
          notifyDraft();
          if (stepIndex < questions.length - 1) {
            stepIndex += 1;
            render(false);
          } else if (typeof options.onSubmit === "function") {
            options.onSubmit(buildAnswers());
          }
        },
      });

      primaryBtnEl = button({
        document,
        variant: "primary",
        text: submitting
          ? textFor("submitting", "Sending…")
          : isLast
            ? (questions.length === 1 ? textFor("submitOne", "Send answer") : textFor("submitMany", "Send answers"))
            : textFor("next", "Next"),
        disabled: submitting || !canAdvance(q, entry),
        attributes: { "data-question-submit": "" },
        onClick: submitCurrent,
      });

      const footerChildren = [
        backBtnEl ? node("div", { document, className: "question-prompt__footer-start", content: backBtnEl }) : node("span", { document }),
        actionGroup({ document, actions: [skipBtnEl, primaryBtnEl] }),
      ];
      children.push(node("div", {
        document,
        className: "question-prompt__footer",
        content: footerChildren,
      }));

      element.replaceChildren(...children);
      if (focusOther && otherInputEl && typeof otherInputEl.focus === "function") {
        otherInputEl.focus();
      }
    }

    render(false);

    return Object.freeze({
      element,
      state: snapshot,
      setSubmitting(next) {
        if (destroyed) return;
        submitting = Boolean(next);
        syncControlStates();
      },
      setError(message) {
        if (destroyed) return;
        errorMessage = typeof message === "string" ? message : String(message || "");
        syncControlStates();
      },
      destroy() {
        if (destroyed) return;
        destroyed = true;
        element.replaceChildren();
      },
    });
  }

  let modelPickerSequence = 0;

  // REQ-PAP-429 / DET-PAP-437 (issue #1787, #1866): One Signal model picker
  // everywhere a model is chosen (Provider -> Model -> Thinking).
  function modelPicker(data = {}, callbacks = {}) {
    const document = resolveDocument(data);
    const view = document.defaultView || root;
    const Providers = view.PapyrusModelProviders || root.PapyrusModelProviders;
    const SelectCtrl = view.PapyrusSelect || root.PapyrusSelect;
    const instanceId = ++modelPickerSequence;
    const idPrefix = typeof data.idPrefix === "string" && data.idPrefix.trim() ? data.idPrefix.trim() : `modelpicker-${instanceId}`;
    const initialLayout = data.layout === "dialog" ? "dialog" : "settings";

    let destroyed = false;
    let currentData = null;
    let currentChoice = null;
    let draftProvider = null;
    let currentGroups = [];
    let currentItems = [];
    const cleanup = [];

    const rootEl = node("div", {
      document,
      className: ["modelpicker", `modelpicker--${initialLayout}`],
      attributes: {
        "data-model-picker": "",
        "data-model-picker-layout": initialLayout,
        ...(data.attributes || {}),
      },
    });

    function createSelectField(part, defaultLabel) {
      const labelEl = node("label", { document, className: "modelpicker__label", content: defaultLabel });
      const select = document.createElement("select");
      select.id = `${idPrefix}-${part}`;
      select.setAttribute("data-model-picker-part", part);
      select.setAttribute("aria-label", defaultLabel);
      select.title = defaultLabel;
      const wrap = node("div", {
        document,
        className: ["field-group", "modelpicker__field", `modelpicker__field--${part}`],
        content: [labelEl, select],
      });
      if (SelectCtrl && typeof SelectCtrl.enhanceSelect === "function") {
        SelectCtrl.enhanceSelect(select, {
          document,
          Signal: publicSignal,
          placement: initialLayout === "dialog" ? "up" : undefined,
          beforeChange: part === "model" ? async (value) => {
            const item = currentItems.find((entry) => entry.key === value);
            if (item && item.actionable) {
              draftProvider = null;
              render();
              if (typeof callbacks.fix === "function") callbacks.fix(item.rawRow);
              return false;
            }
            return true;
          } : undefined,
        });
      }
      const trigger = wrap.querySelector(".cselect-trigger");
      if (trigger) {
        trigger.id = `${select.id}-trigger`;
        trigger.setAttribute("aria-label", defaultLabel);
        labelEl.setAttribute("for", trigger.id);
      } else {
        labelEl.setAttribute("for", select.id);
      }
      return { part, labelEl, select, wrap, trigger };
    }

    const providerField = createSelectField("provider", "AI provider");
    const modelField = createSelectField("model", "Model");
    const thinkingField = createSelectField("thinking", "Thinking");
    providerField.wrap.hidden = false;
    modelField.wrap.hidden = false;
    const messageEl = node("p", {
      document,
      className: "modelpicker__message",
      attributes: { role: "status", "aria-live": "polite" },
    });
    messageEl.hidden = true;
    rootEl.append(providerField.wrap, modelField.wrap, thinkingField.wrap, messageEl);

    function label(key, fallback) {
      const labels = (currentData && currentData.labels) || {};
      return typeof labels[key] === "string" && labels[key] ? labels[key] : fallback;
    }

    function formatDownloadSize(bytes) {
      const value = Number(bytes) || 0;
      if (value <= 0) return "";
      const gb = value / (1024 * 1024 * 1024);
      if (gb >= 1) return `${gb.toFixed(1)} GB`;
      const mb = value / (1024 * 1024);
      if (mb >= 1) return `${Math.round(mb)} MB`;
      return `${Math.max(1, Math.round(value / 1024))} KB`;
    }

    function formatLevel(value) {
      if (!value) return label("automatic", "Automatic");
      const text = String(value);
      return label(`thinking_${text}`, text.charAt(0).toUpperCase() + text.slice(1));
    }

    function normalizeChoiceValue(raw) {
      if (!raw || typeof raw.model !== "string" || !raw.model.trim()) return null;
      const out = { model: raw.model.trim() };
      if (typeof raw.route === "string" && raw.route.trim()) out.route = raw.route.trim();
      if (typeof raw.thinking === "string" && raw.thinking.trim()) out.thinking = raw.thinking.trim();
      return out;
    }

    function sameChoice(a, b) {
      if (!a || !b) return a === b;
      return a.model === b.model && (a.route || null) === (b.route || null) && (a.thinking || null) === (b.thinking || null);
    }

    function providerIdForModel(modelRef) {
      const slash = String(modelRef || "").indexOf("/");
      if (slash <= 0) return "";
      const rawProvider = modelRef.slice(0, slash);
      if (Providers && typeof Providers.providerGroup === "function") {
        return Providers.providerGroup(rawProvider)?.id || rawProvider;
      }
      return rawProvider === "mistralrs" || rawProvider === "prism" ? "papyrus" : rawProvider;
    }

    function providerDisplayName(providerId) {
      if (Providers && typeof Providers.displayName === "function") {
        const name = Providers.displayName(providerId);
        if (name) return name;
      }
      return providerId || "";
    }

    function normalizeGroups(nextData) {
      const fn = nextData.function || "writing";
      const isWriting = fn === "writing";
      const rawProviders = Array.isArray(nextData.listing && nextData.listing.providers)
        ? nextData.listing.providers
        : [];
      const groups = [];
      for (const group of rawProviders) {
        if (!group || !group.provider) continue;
        const canonical = Providers && typeof Providers.providerGroup === "function"
          ? Providers.providerGroup(group.provider)
          : null;
        const provider = String(canonical ? canonical.id : group.provider);
        const name = String(group.name || (canonical && canonical.name) || provider);
        const runs = group.runs || (canonical && canonical.runs) || "online";
        const models = (Array.isArray(group.models) ? group.models : []).filter((row) => row && row.ref && (isWriting || !row.automatic));
        if (!models.length) continue;
        groups.push({ provider, name, runs, models });
      }
      return groups;
    }

    function buildModelItems(group) {
      if (!group) return [];
      const items = [];
      for (const row of group.models) {
        const capabilities = row.capabilities || {};
        const status = row.status || "ready";
        const statusDetail = row.status_detail || null;
        const actionable = status === "needs_key";
        const disabled = status === "unavailable";
        if (row.automatic && Array.isArray(row.routes) && row.routes.length > 0) {
          items.push({
            key: row.ref,
            ref: row.ref,
            route: null,
            label: label("automatic", "Automatic"),
            description: row.description || "",
            capabilities,
            status,
            statusDetail,
            thinkingLevels: [],
            defaultThinking: null,
            actionable,
            disabled,
            rawRow: row,
          });
          for (const route of row.routes) {
            const efforts = Array.isArray(route.efforts) ? route.efforts : [];
            const defaultThinking = typeof route.default === "string" && efforts.includes(route.default)
              ? route.default
              : (efforts[0] || null);
            items.push({
              key: `${row.ref}::route=${route.mode}`,
              ref: row.ref,
              route: route.mode,
              label: route.label || route.mode,
              description: row.description || "",
              capabilities,
              status,
              statusDetail,
              thinkingLevels: efforts,
              defaultThinking,
              actionable,
              disabled,
              rawRow: row,
            });
          }
        } else {
          const levels = row.thinking && Array.isArray(row.thinking.levels) ? row.thinking.levels : [];
          const defaultThinking = row.thinking && typeof row.thinking.default === "string" && levels.includes(row.thinking.default)
            ? row.thinking.default
            : (levels[0] || null);
          items.push({
            key: row.ref,
            ref: row.ref,
            route: null,
            label: row.automatic ? label("automatic", "Automatic") : (row.label || row.ref),
            description: row.description || "",
            capabilities,
            status,
            statusDetail,
            thinkingLevels: levels,
            defaultThinking,
            actionable,
            disabled,
            rawRow: row,
          });
        }
      }
      return items;
    }

    function resolveThinkingForItem(item, savedThinking) {
      const levels = item && Array.isArray(item.thinkingLevels) ? item.thinkingLevels : [];
      if (levels.length === 0) return null;
      if (savedThinking && levels.includes(savedThinking)) return savedThinking;
      return item.defaultThinking || levels[0];
    }

    function modelStatusText(item) {
      if (item.status === "ready") return label("ready", "Ready");
      if (item.status === "needs_key") return label("needsKey", "Add a key");
      if (item.status === "download") {
        const size = formatDownloadSize(item.statusDetail && item.statusDetail.bytes);
        return size ? label("download", "Download · {size}").replace("{size}", size) : label("downloadPlain", "Download");
      }
      return label("unavailable", "No longer available");
    }

    function setFieldLabel(field, text) {
      field.labelEl.textContent = text;
      field.select.setAttribute("aria-label", text);
      field.select.title = text;
      if (field.trigger) {
        field.trigger.setAttribute("aria-label", text);
        field.trigger.title = text;
      }
    }

    function fillOptions(select, nodes, value) {
      select.replaceChildren(...nodes);
      for (const option of select.options) {
        option.selected = String(option.value) === String(value);
      }
      select.value = value == null ? "" : String(value);
    }

    function buildOption(text, value, { disabled = false, actionable = false, description = "", origin = "", selected = false } = {}) {
      const option = document.createElement("option");
      option.textContent = text;
      option.value = value == null ? "" : String(value);
      if (disabled && !actionable) option.disabled = true;
      if (actionable) option.dataset.actionable = "true";
      if (description) option.dataset.description = description;
      if (origin) option.dataset.origin = origin;
      if (selected) option.selected = true;
      return option;
    }

    function render() {
      const layout = currentData.layout === "dialog" ? "dialog" : "settings";
      const allowNone = Boolean(currentData.allowNone);
      const disabled = Boolean(currentData.disabled);
      const groups = currentGroups = normalizeGroups(currentData);
      const choice = currentChoice;

      rootEl.classList.toggle("modelpicker--settings", layout === "settings");
      rootEl.classList.toggle("modelpicker--dialog", layout === "dialog");
      rootEl.setAttribute("data-model-picker-layout", layout);

      setFieldLabel(providerField, label("provider", "AI provider"));
      setFieldLabel(modelField, label("model", "Model"));
      setFieldLabel(thinkingField, label("thinking", "Thinking"));

      let activeProviderId = "";
      let activeModelKey = "";
      let providerError = false;
      let modelError = false;
      let thinkingError = false;
      let errorMessage = "";
      let providerExtraOption = null;
      let modelExtraOption = null;
      let thinkingLevels = [];
      let thinkingValue = "";
      let showThinking = false;
      let activeGroup = null;

      if (draftProvider && groups.some((g) => g.provider === draftProvider)) {
        activeProviderId = draftProvider;
        activeGroup = groups.find((g) => g.provider === draftProvider) || null;
        currentItems = buildModelItems(activeGroup);
        activeModelKey = "";
      } else if (choice) {
        activeGroup = groups.find((group) => buildModelItems(group).some((item) => item.ref === choice.model && (item.route || null) === (choice.route || null)))
          || groups.find((group) => group.provider === providerIdForModel(choice.model))
          || null;
        if (!activeGroup) {
          currentItems = [];
          providerError = true;
          modelError = true;
          errorMessage = label("unavailableChoice", "No longer available · choose another model");
          const savedProvider = providerIdForModel(choice.model);
          activeProviderId = "__unavailable_provider__";
          providerExtraOption = buildOption(
            label("unavailableOption", "{value} (unavailable)").replace("{value}", providerDisplayName(savedProvider) || savedProvider || choice.model),
            activeProviderId,
            { disabled: true, selected: true },
          );
          activeModelKey = "__unavailable_model__";
          modelExtraOption = buildOption(
            label("unavailableOption", "{value} (unavailable)").replace("{value}", choice.route ? `${choice.model} (${choice.route})` : choice.model),
            activeModelKey,
            { disabled: true, selected: true },
          );
        } else {
          activeProviderId = activeGroup.provider;
          currentItems = buildModelItems(activeGroup);
          const matchedItem = currentItems.find((item) => item.ref === choice.model && (item.route || null) === (choice.route || null));
          if (!matchedItem) {
            modelError = true;
            const unavailableParent = choice.route
              ? currentItems.find((item) => item.ref === choice.model && !item.route && item.status === "unavailable")
              : null;
            errorMessage = (unavailableParent && unavailableParent.statusDetail && unavailableParent.statusDetail.reason)
              || label("unavailableChoice", "No longer available · choose another model");
            activeModelKey = "__unavailable_model__";
            modelExtraOption = buildOption(
              label("unavailableOption", "{value} (unavailable)").replace("{value}", choice.route ? `${choice.model} (${choice.route})` : choice.model),
              activeModelKey,
              { disabled: true, selected: true },
            );
          } else if (matchedItem.status === "unavailable") {
            modelError = true;
            activeModelKey = matchedItem.key;
            errorMessage = (matchedItem.statusDetail && matchedItem.statusDetail.reason)
              || label("unavailableChoice", "No longer available · choose another model");
          } else {
            activeModelKey = matchedItem.key;
            thinkingLevels = matchedItem.thinkingLevels || [];
            if (choice.thinking && !thinkingLevels.includes(choice.thinking)) {
              thinkingError = true;
              showThinking = true;
              thinkingValue = choice.thinking;
              errorMessage = label("unavailableChoice", "No longer available · choose another model");
            } else if (thinkingLevels.length > 0) {
              showThinking = true;
              thinkingValue = choice.thinking || matchedItem.defaultThinking || thinkingLevels[0];
            }
          }
        }
      } else {
        currentItems = [];
      }

      // Build Provider Select (<optgroup label="Online"> / <optgroup label="On this computer">)
      const providerNodes = [];
      if (allowNone) {
        providerNodes.push(buildOption(label("none", "None"), "", { selected: activeProviderId === "" }));
      } else if (groups.length === 0) {
        providerNodes.push(buildOption(label("noProviders", "No providers enabled"), "", { disabled: true, selected: activeProviderId === "" }));
      } else if (!activeProviderId) {
        providerNodes.push(buildOption(label("chooseProvider", "Choose a provider"), "", { selected: true }));
      }
      if (providerExtraOption) providerNodes.push(providerExtraOption);

      const sectionSpecs = [
        ["online", label("online", "Online"), (runs) => runs !== "this_computer" && runs !== "local"],
        ["this_computer", label("thisComputer", "On this computer"), (runs) => runs === "this_computer" || runs === "local"],
      ];
      for (const [, sectionLabel, matchesRuns] of sectionSpecs) {
        const entries = groups.filter((group) => matchesRuns(group.runs));
        if (!entries.length) continue;
        const optgroup = document.createElement("optgroup");
        optgroup.label = sectionLabel;
        for (const group of entries) {
          optgroup.appendChild(buildOption(group.name, group.provider, { selected: activeProviderId === group.provider }));
        }
        providerNodes.push(optgroup);
      }
      providerField.select.disabled = disabled || (!allowNone && groups.length === 0 && !providerExtraOption);
      fillOptions(providerField.select, providerNodes, activeProviderId);

      // Build Model Select (always visible once a provider is selected, disabled only if None / no providers)
      const modelNodes = [];
      const hasProvider = Boolean(activeGroup) || Boolean(modelExtraOption);
      if (modelExtraOption) modelNodes.push(modelExtraOption);
      if (!activeGroup) {
        if (!modelExtraOption) {
          modelNodes.push(buildOption(allowNone ? label("none", "None") : label("chooseModel", "Choose a model"), "", { selected: true }));
        }
      } else {
        if (!activeModelKey) {
          modelNodes.push(buildOption(label("chooseModel", "Choose a model"), "", { selected: true }));
        }
        for (const item of currentItems) {
          const descParts = [];
          if (item.description) descParts.push(item.description);
          if (item.capabilities && item.capabilities.files === true) descParts.push(label("readsFiles", "Reads files"));
          if (item.capabilities && item.capabilities.web_search === true) descParts.push(label("searchesWeb", "Searches the web"));
          modelNodes.push(buildOption(item.label, item.key, {
            disabled: item.disabled,
            actionable: item.actionable,
            description: descParts.join(" · "),
            origin: modelStatusText(item),
            selected: activeModelKey === item.key,
          }));
        }
      }
      modelField.select.disabled = disabled || !hasProvider;
      fillOptions(modelField.select, modelNodes, activeModelKey);

      // Build Thinking Select (visible only when levels exist OR unavailable saved thinking)
      thinkingField.wrap.hidden = !showThinking;
      if (showThinking) {
        // Issue #1916: when a model offers thinking levels, list only those offered
        // levels (no synthetic Automatic); keep Automatic only to clear an unavailable
        // stale saved level on a model that offers no thinking levels.
        const thinkingNodes = thinkingLevels.length === 0 && thinkingError && thinkingValue
          ? [buildOption(label("automatic", "Automatic"), "", { selected: false })]
          : [];
        for (const level of thinkingLevels) {
          thinkingNodes.push(buildOption(formatLevel(level), level, { selected: thinkingValue === level }));
        }
        if (thinkingError && thinkingValue) {
          thinkingNodes.push(buildOption(
            label("unavailableOption", "{value} (unavailable)").replace("{value}", formatLevel(thinkingValue)),
            thinkingValue,
            { disabled: true, selected: true },
          ));
        }
        thinkingField.select.disabled = disabled;
        fillOptions(thinkingField.select, thinkingNodes, thinkingValue);
      } else {
        thinkingField.select.replaceChildren();
        thinkingField.select.value = "";
      }

      const anyUnavailable = providerError || modelError || thinkingError;
      rootEl.classList.toggle("modelpicker--unavailable", anyUnavailable);
      messageEl.hidden = !errorMessage;
      messageEl.textContent = errorMessage;

      for (const [field, hasError] of [[providerField, providerError], [modelField, modelError], [thinkingField, thinkingError]]) {
        field.select._cselect?.refresh();
        if (field.trigger) field.trigger.classList.toggle("cselect-trigger--error", Boolean(hasError));
      }
    }

    function commitChoice(nextChoice) {
      draftProvider = null;
      currentChoice = nextChoice;
      render();
      if (typeof callbacks.choose === "function") callbacks.choose(nextChoice);
    }

    function buildChoiceForItem(item, savedThinking) {
      const nextThinking = resolveThinkingForItem(item, savedThinking);
      return {
        model: item.ref,
        ...(item.route ? { route: item.route } : {}),
        ...(nextThinking ? { thinking: nextThinking } : {}),
      };
    }

    function onProviderChange() {
      const nextProviderId = providerField.select.value;
      if (currentData.allowNone && nextProviderId === "") {
        commitChoice(null);
        return;
      }
      const group = currentGroups.find((entry) => entry.provider === nextProviderId);
      if (!group) {
        render();
        return;
      }
      const items = buildModelItems(group);
      const ready = items.find((item) => item.status === "ready" || item.status === "download");
      if (!ready) {
        draftProvider = group.provider;
        render();
        return;
      }
      const savedThinking = currentChoice && currentChoice.thinking;
      commitChoice(buildChoiceForItem(ready, savedThinking));
    }

    function onModelChange() {
      const item = currentItems.find((entry) => entry.key === modelField.select.value);
      if (!item) {
        render();
        return;
      }
      if (item.actionable) {
        if (typeof callbacks.fix === "function") callbacks.fix(item.rawRow);
        render();
        return;
      }
      if (item.disabled) {
        render();
        return;
      }
      const savedThinking = currentChoice && currentChoice.thinking;
      commitChoice(buildChoiceForItem(item, savedThinking));
    }

    function onThinkingChange() {
      if (draftProvider || !currentChoice || !currentChoice.model) {
        render();
        return;
      }
      const nextLevel = String(thinkingField.select.value || "").trim();
      const nextChoice = {
        model: currentChoice.model,
        ...(currentChoice.route ? { route: currentChoice.route } : {}),
        ...(nextLevel ? { thinking: nextLevel } : {}),
      };
      commitChoice(nextChoice);
    }

    for (const [select, handler] of [
      [providerField.select, onProviderChange],
      [modelField.select, onModelChange],
      [thinkingField.select, onThinkingChange],
    ]) {
      select.addEventListener("change", handler);
      cleanup.push(() => select.removeEventListener("change", handler));
    }

    function update(nextData = {}) {
      if (destroyed) throw new TypeError("modelPicker is destroyed");
      const nextChoice = normalizeChoiceValue(nextData.choice);
      if (!sameChoice(nextChoice, currentChoice)) {
        draftProvider = null;
      }
      currentData = nextData || {};
      currentChoice = nextChoice;
      render();
      return controller;
    }

    const controller = {
      element: rootEl,
      update,
      destroy() {
        if (destroyed) return;
        destroyed = true;
        cleanup.splice(0).forEach((remove) => remove());
      },
    };
    update(data);
    return controller;
  }

  // Folder leading icon (DET-PAP-202, issue #496): the same materialIcon
  // a document row uses, rust when the folder has objects.
  function folderMark(options = {}) {
    const document = resolveDocument(options);
    if (options.count == null || !Number.isFinite(Number(options.count))) {
      throw new TypeError("folderMark count must be a finite number");
    }
    const count = Number(options.count);
    const populated = options.populated != null ? Boolean(options.populated) : count > 0;
    return materialIcon({
      document,
      symbol: "folder",
      className: [...classes(options.className), ...(populated ? ["folder-mark--populated"] : [])],
    });
  }

  // Secondary new-document / new-folder pair (DET-PAP-202, issue #554).
  function folderCreate(options = {}) {
    const document = resolveDocument(options);
    const name = options.name == null ? "" : String(options.name);
    if (!name.trim()) throw new TypeError("folderCreate name is required");
    const allowFolder = options.canCreateFolder !== false, unavailable = options.unavailable ?? "disable";
    if (!["disable", "omit"].includes(unavailable)) throw new TypeError("unsupported folderCreate unavailable presentation");
    const labels = options.labels || {};
    if (options.tooltips != null && typeof options.tooltips !== "boolean") throw new TypeError("folderCreate tooltips must be boolean");
    return node("span", {
      document,
      className: ["folder-create", ...classes(options.className)],
      attributes: options.attributes,
      content: [
        iconButton({
          document,
          symbol: "note_add",
          label: labels.addDocument || ("New document in " + name),
          tooltip: options.tooltips === true,
          onClick: options.onAddDocument,
        }),
        ...(allowFolder || unavailable === "disable" ? [iconButton({
          document,
          symbol: "create_new_folder",
          label: labels.addFolder || ("New folder in " + name),
          tooltip: options.tooltips === true,
          disabledTooltip: options.tooltips === true ? labels.folderUnavailable || "This folder can contain documents only." : undefined,
          disabled: !allowFolder,
          onClick: allowFolder ? options.onAddFolder : undefined,
        })] : []),
      ],
    });
  }

  // REQ-PAP-186 / issue #1487: the folder destination chooser. One hierarchy
  // with expand and collapse, name search that shows each folder's path,
  // recent destinations and tree keyboard use. The caller decides which
  // folders are eligible; the picker never invents a destination.
  function folderPicker(options = {}) {
    const document = resolveDocument(options);
    if (!Array.isArray(options.folders) || !options.folders.length) throw new TypeError("folderPicker folders must be a non-empty array");
    const labels = options.labels || {};
    const text = (key, fallback) => (typeof labels[key] === "string" && labels[key].trim() ? labels[key] : fallback);
    const byId = new Map(), childIds = new Map();
    let rootId = null;
    for (const value of options.folders) {
      const id = value && typeof value.id === "string" ? value.id : "";
      if (!id || byId.has(id) || typeof value.name !== "string" || !value.name.trim()) throw new TypeError("folderPicker folders need a unique id and a name");
      if (value.parentId != null && (typeof value.parentId !== "string" || !value.parentId)) throw new TypeError("folderPicker parentId must be a folder id or null");
      for (const flag of ["eligible", "current", "hidden", "populated"]) {
        if (value[flag] != null && typeof value[flag] !== "boolean") throw new TypeError("folderPicker " + flag + " must be a boolean");
      }
      const parentId = value.parentId ?? null;
      if (parentId === null) {
        if (rootId !== null) throw new TypeError("folderPicker needs exactly one root");
        rootId = id;
      }
      byId.set(id, { id, parentId, name: value.name, eligible: value.eligible === true, current: value.current === true, hidden: value.hidden === true, populated: value.populated === true });
    }
    if (rootId === null) throw new TypeError("folderPicker needs exactly one root");
    for (const folder of byId.values()) {
      if (folder.parentId === null) continue;
      if (!byId.has(folder.parentId)) throw new TypeError("folderPicker parent is missing: " + folder.parentId);
      if (!childIds.has(folder.parentId)) childIds.set(folder.parentId, []);
      childIds.get(folder.parentId).push(folder.id);
    }
    const depths = new Map([[rootId, 0]]), order = [];
    (function index(id, trail) {
      if (trail.has(id)) throw new TypeError("folderPicker hierarchy contains a cycle");
      order.push(id);
      for (const child of childIds.get(id) || []) {
        depths.set(child, depths.get(id) + 1);
        index(child, new Set([...trail, id]));
      }
    })(rootId, new Set());
    if (order.length !== byId.size) throw new TypeError("folderPicker hierarchy contains a cycle");
    // A hidden folder hides its whole subtree: a folder never moves into itself.
    const concealed = new Set();
    for (const id of order) {
      const folder = byId.get(id);
      if (folder.hidden || (folder.parentId !== null && concealed.has(folder.parentId))) concealed.add(id);
    }
    if (concealed.has(rootId)) throw new TypeError("folderPicker root cannot be hidden");
    const ancestors = id => { const path = []; for (let cursor = byId.get(id)?.parentId ?? null; cursor !== null; cursor = byId.get(cursor).parentId) path.unshift(cursor); return path; };
    const pathFor = id => [...ancestors(id), id].map(item => byId.get(item).name).join(" / ");
    const fold = value => value.normalize("NFD").replace(/\p{M}+/gu, "").toLocaleLowerCase();
    const visibleChildren = id => (childIds.get(id) || []).filter(child => !concealed.has(child));
    const expanded = new Set([rootId]);
    for (const folder of byId.values()) if (folder.current && !concealed.has(folder.id)) for (const id of ancestors(folder.id)) expanded.add(id);
    if (options.expanded != null) {
      if (!Array.isArray(options.expanded)) throw new TypeError("folderPicker expanded must be an array");
      for (const id of options.expanded) if (byId.has(id) && !concealed.has(id)) { expanded.add(id); for (const parent of ancestors(id)) expanded.add(parent); }
    }
    if (options.recent != null && !Array.isArray(options.recent)) throw new TypeError("folderPicker recent must be an array");
    const recent = [...new Set(options.recent || [])].filter(id => byId.get(id)?.eligible && !concealed.has(id)).slice(0, 5);
    let query = "", selectedId = null, focusId = null, destroyed = false;
    if (options.selected != null) {
      if (!byId.get(options.selected)?.eligible || concealed.has(options.selected)) throw new TypeError("folderPicker selected must be an eligible folder");
      selectedId = options.selected;
    }

    const search = field({
      document,
      type: "search",
      label: text("search", "Find a folder"),
      placeholder: text("searchPlaceholder", "Find a folder by name"),
      autocomplete: "off",
      maxLength: 256,
      attributes: { "data-folder-picker-search": "", spellcheck: "false" },
    });
    const results = node("div", { document, className: "folder-picker__results", attributes: { "data-folder-picker-results": "" } });
    const status = node("p", { document, className: "visually-hidden", attributes: { role: "status", "aria-live": "polite" } });
    const element = node("div", {
      document,
      className: ["folder-picker", ...classes(options.className)],
      content: [search, status, results],
      attributes: { "data-signal-owner": "folderPicker", ...(options.attributes || {}) },
    });

    function option(id, mode, sectionKey) {
      const folder = byId.get(id), kids = visibleChildren(id), open = expanded.has(id);
      const tree = mode === "tree", key = sectionKey + ":" + id;
      const tile = listTile({
        document,
        title: folder.name,
        detail: mode === "tree" || folder.parentId === null ? null : pathFor(folder.parentId),
        status: folder.current ? { text: text("current", "Current folder"), variant: "outline" } : null,
        interactive: true,
        active: id === selectedId,
        attributes: {
          "data-folder-picker-option": id,
          "data-folder-picker-key": key,
          "aria-pressed": folder.eligible ? String(id === selectedId) : null,
          "aria-disabled": folder.eligible ? null : "true",
          "aria-label": pathFor(id) + (folder.current ? ", " + text("current", "Current folder") : ""),
          "aria-expanded": tree && kids.length ? String(open) : null,
          tabindex: "-1",
        },
        onClick: () => { focusId = key; if (folder.eligible) setSelected(id); else render(); },
      });
      tile.addEventListener("dblclick", () => { if (folder.eligible) choose(id); });
      const toggle = tree && kids.length ? iconButton({
        document,
        symbol: "chevron_right",
        variant: "quiet",
        label: (open ? text("collapse", "Collapse") : text("expand", "Expand")) + " " + folder.name,
        title: open ? text("collapse", "Collapse") : text("expand", "Expand"),
        attributes: { "data-folder-picker-disclosure": id, "aria-expanded": String(open), tabindex: "-1" },
        onClick: () => { focusId = key; toggleOpen(id); },
      }) : null;
      return listItem({
        document,
        id: key,
        depth: tree ? depths.get(id) + 1 : undefined,
        expanded: tree && kids.length ? open : undefined,
        // Issue #1488: like the library tree, a folder holding documents is populated too.
        leading: folderMark({ document, count: kids.length, populated: kids.length > 0 || folder.populated }),
        tile,
        trailing: toggle,
        attributes: { "data-folder-picker-row": id },
      });
    }
    function treeRows() {
      const rows = [];
      (function walk(id) {
        rows.push(option(id, "tree", "tree"));
        if (expanded.has(id)) for (const child of visibleChildren(id)) walk(child);
      })(rootId);
      return rows;
    }
    function render() {
      if (destroyed) return;
      const hadFocus = results.contains(document.activeElement);
      const scrollTop = results.scrollTop;
      const sections = [];
      if (query) {
        const needle = fold(query);
        const matches = order.filter(id => !concealed.has(id) && fold(byId.get(id).name).includes(needle));
        const eligible = matches.filter(id => byId.get(id).eligible).length;
        status.textContent = (labels.matches || ((count) => count === 1 ? "1 folder found" : count + " folders found"))(eligible);
        sections.push(listSection({
          document,
          label: text("results", "Matching folders"),
          appearance: "flush",
          count: eligible,
          countLabel: status.textContent,
          attributes: { "data-folder-picker-section": "results" },
          items: matches.map(id => option(id, "flat", "match")),
          empty: listEmpty({ document, title: (labels.noMatch || (value => "No folder is called “" + value + "”"))(query), supporting: text("noMatchSupporting", "Check the spelling, or clear the search to browse all folders.") }),
        }));
      } else {
        status.textContent = "";
        if (recent.length) sections.push(listSection({
          document,
          label: text("recent", "Recent"),
          appearance: "flush",
          attributes: { "data-folder-picker-section": "recent" },
          items: recent.map(id => option(id, "flat", "recent")),
        }));
        sections.push(listSection({
          document,
          label: text("all", "All folders"),
          appearance: "flush",
          tree: true,
          attributes: { "data-folder-picker-section": "tree" },
          items: treeRows(),
        }));
      }
      results.replaceChildren(...sections);
      const keys = optionNodes().map(tile => tile.dataset.folderPickerKey);
      if (!keys.includes(focusId)) focusId = keys.find(key => key.endsWith(":" + selectedId)) || keys[0] || null;
      for (const tile of optionNodes()) tile.setAttribute("tabindex", tile.dataset.folderPickerKey === focusId ? "0" : "-1");
      results.scrollTop = scrollTop;
      if (hadFocus) focusOption(focusId);
    }
    function optionNodes() { return Array.from(results.querySelectorAll("[data-folder-picker-key]")); }
    function focusOption(key) {
      const tile = optionNodes().find(item => item.dataset.folderPickerKey === key);
      if (!tile) return false;
      focusId = key;
      for (const item of optionNodes()) item.setAttribute("tabindex", item === tile ? "0" : "-1");
      tile.focus({ preventScroll: true });
      tile.scrollIntoView?.({ block: "nearest" });
      return true;
    }
    function setSelected(id) {
      if (destroyed) return;
      if (id !== null && (!byId.get(id)?.eligible || concealed.has(id))) throw new TypeError("folderPicker cannot select an ineligible folder");
      const changed = selectedId !== id;
      selectedId = id;
      render();
      if (changed) options.onSelect?.(id === null ? null : { id, path: pathFor(id) });
    }
    function choose(id) {
      if (destroyed || !byId.get(id)?.eligible || concealed.has(id)) return;
      if (selectedId !== id) setSelected(id);
      options.onChoose?.({ id, path: pathFor(id) });
    }
    function toggleOpen(id, open = !expanded.has(id)) {
      if (destroyed || !visibleChildren(id).length || expanded.has(id) === open) return false;
      if (open) expanded.add(id); else expanded.delete(id);
      render();
      return true;
    }
    function setQuery(value) {
      if (destroyed) return;
      const next = String(value ?? "").trim();
      if (String(search.value ?? "").trim() !== next) search.value = next;
      if (next === query) return;
      query = next;
      focusId = null;
      results.scrollTop = 0;
      render();
    }
    search.addEventListener("input", () => setQuery(search.value));
    search.addEventListener("keydown", event => {
      if (event.key !== "ArrowDown" && event.key !== "Enter") return;
      const first = optionNodes()[0];
      if (!first) return;
      event.preventDefault();
      focusOption(first.dataset.folderPickerKey);
      if (event.key === "Enter" && byId.get(first.dataset.folderPickerOption).eligible) setSelected(first.dataset.folderPickerOption);
    });
    results.addEventListener("keydown", event => {
      const tile = event.target.closest?.("[data-folder-picker-key]");
      if (!tile || event.altKey || event.ctrlKey || event.metaKey) return;
      const nodes = optionNodes(), index = nodes.indexOf(tile), id = tile.dataset.folderPickerOption;
      const tree = tile.dataset.folderPickerKey.startsWith("tree:");
      const move = target => { if (target) { event.preventDefault(); focusOption(target.dataset.folderPickerKey); } };
      if (event.key === "ArrowDown") move(nodes[index + 1]);
      else if (event.key === "ArrowUp") { if (index === 0) { event.preventDefault(); search.focus(); } else move(nodes[index - 1]); }
      else if (event.key === "Home") move(nodes[0]);
      else if (event.key === "End") move(nodes[nodes.length - 1]);
      else if (event.key === "ArrowRight" && tree) {
        event.preventDefault();
        if (visibleChildren(id).length && !expanded.has(id)) toggleOpen(id, true);
        else if (expanded.has(id)) focusOption("tree:" + visibleChildren(id)[0]);
      } else if (event.key === "ArrowLeft" && tree) {
        event.preventDefault();
        if (expanded.has(id) && id !== rootId) toggleOpen(id, false);
        else if (byId.get(id).parentId !== null) focusOption("tree:" + byId.get(id).parentId);
      } else if (event.key === "Enter") { event.preventDefault(); choose(id); }
      else if (event.key === " ") { event.preventDefault(); if (byId.get(id).eligible) setSelected(id); }
      else if (event.key.length === 1 && !/\s/.test(event.key)) { search.focus(); }
    });
    results.addEventListener("focusin", event => {
      const tile = event.target.closest?.("[data-folder-picker-key]");
      if (tile) focusId = tile.dataset.folderPickerKey;
    });
    render();
    element.controller = Object.freeze({
      get selected() { return selectedId === null ? null : { id: selectedId, path: pathFor(selectedId) }; },
      get query() { return query; },
      select(id) { setSelected(id); },
      setQuery,
      expand(id) { return toggleOpen(id, true); },
      collapse(id) { return toggleOpen(id, false); },
      pathFor(id) { if (!byId.has(id)) throw new TypeError("folderPicker folder is unknown"); return pathFor(id); },
      focusSearch() { search.focus(); },
      snapshot() {
        return {
          query,
          selected: selectedId,
          expanded: order.filter(id => expanded.has(id)),
          recent: [...recent],
          options: optionNodes().map(tile => ({ id: tile.dataset.folderPickerOption, section: tile.dataset.folderPickerKey.split(":")[0], eligible: tile.getAttribute("aria-disabled") !== "true" })),
        };
      },
      destroy() { destroyed = true; },
    });
    return element;
  }

  // Issue #1191: the older list's folderItem and librarySidebar are retired.

  // In-content page header (DET-PAP-308): heading, optional badge, extra slot
  // and trailing Action Group. Distinct from headerBar application chrome.
  function pageHeader(options = {}) {
    const document = resolveDocument(options);
    if (!isNode(document, options.heading)) {
      throw new TypeError("pageHeader heading must be a Node");
    }
    if (options.badge != null && !isNode(document, options.badge)) {
      throw new TypeError("pageHeader badge must be a Node");
    }
    if (options.extra != null && !isNode(document, options.extra)) {
      throw new TypeError("pageHeader extra must be a Node");
    }
    if (options.actions != null && !isNode(document, options.actions)) {
      throw new TypeError("pageHeader actions must be a Node");
    }
    return node("header", {
      document,
      className: ["page-header", ...classes(options.className)],
      attributes: options.attributes,
      content: [
        node("div", {
          document,
          className: "page-header__identity",
          content: [options.heading, options.badge, options.extra].filter(Boolean),
        }),
        options.actions
          ? node("div", { document, className: "page-header__actions", content: options.actions })
          : null,
      ].filter(Boolean),
    });
  }

  // REQ-PAP-357 / DET-PAP-350: a heading that navigates a scope, not an action Button.
  function navigationHeading(options = {}) {
    const document = resolveDocument(options), level = options.level ?? 2, presentation = options.presentation ?? "plain";
    if (typeof options.title !== "string" || !options.title.trim() || !Number.isInteger(level) || level < 1 || level > 6) {
      throw new TypeError("navigationHeading requires a title and heading level 1..6");
    }
    if (!["plain", "region"].includes(presentation)) throw new TypeError("invalid navigationHeading presentation");
    const href = options.href;
    if (typeof href !== "string" || !href.trim() || /[\s\\]/.test(href) || !/^(?:https?:\/\/[^/]+|\/(?!\/)|\?|#)/i.test(href)) {
      throw new TypeError("navigationHeading requires an http(s), root-relative, query or fragment URL");
    }
    if (options.onNavigate != null && typeof options.onNavigate !== "function") throw new TypeError("onNavigate must be a function");
    const link = node("a", { document, className: "navigation-heading__link", text: options.title,
      attributes: { ...options.attributes, href, ...(options.label ? { "aria-label": options.label } : {}), ...(presentation === "region" ? { title: options.title } : {}) } });
    const measure = presentation === "region" ? node("span", { document, className: "navigation-heading__measure", text: options.title, attributes: { "aria-hidden": "true" } }) : null;
    let destroyed = false, fitted = null, budget = null;
    function activate(event) {
      if (destroyed) { event.preventDefault(); return; }
      if (event.defaultPrevented || (event.button != null && event.button !== 0) || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !options.onNavigate) return;
      event.preventDefault(); options.onNavigate(event);
    }
    link.addEventListener("click", activate);
    const heading = node("h" + level, { document, className: "heading navigation-heading" + (measure ? " navigation-heading--region" : ""), attributes: measure ? { "data-orientation": "horizontal" } : undefined, content: [link, measure].filter(Boolean) });
    function layout(size) {
      if (!size || [size.width, size.height].some(value => !Number.isFinite(value) || value < 0)) throw new TypeError("invalid navigationHeading layout budget");
      if (destroyed) return fitted && { ...fitted };
      heading.hidden = false;
      measure.style.fontSize = ""; measure.style.width = "max-content";
      const view = document.defaultView || root, styles = view.getComputedStyle?.(measure), rootSize = parseFloat(view.getComputedStyle?.(document.documentElement)?.fontSize) || 16;
      const minimumRole = styles?.getPropertyValue?.("--type-region-name-min") || "10px", minimum = parseFloat(minimumRole) * (minimumRole.trim().endsWith("rem") ? rootSize : 1) || 10;
      const maximum = parseFloat(styles?.fontSize) || 20, line = parseFloat(styles?.lineHeight) / maximum || 1.12;
      const measuredWidth = measure.getBoundingClientRect?.().width || options.title.length * maximum * .6;
      const limit = Math.max(1, Math.floor(parseFloat(styles?.getPropertyValue?.("--region-name-lines")) || 2));
      // REQ-PAP-357 / UT-PAP-655: fit complete wrapped text first; when it
      // cannot fit at micro type, keep bounded text with native line ellipsis.
      function measured(fontSize) {
        const inline = Math.min(size.width, measuredWidth * fontSize / maximum), lineHeight = fontSize * line;
        measure.style.fontSize = fontSize + "px"; measure.style.width = inline + "px";
        const block = measure.getBoundingClientRect?.().height;
        const lines = Math.max(1, block ? Math.round(block / lineHeight) : Math.ceil(measuredWidth * fontSize / maximum / Math.max(inline, .001)));
        const available = Math.max(0, Math.min(limit, Math.floor((size.height + .001) / lineHeight)));
        return { inline, lineHeight, lines, available, fits: inline > 0 && lines <= available };
      }
      let fontSize = minimum, current = measured(minimum);
      const orientation = size.width > 0 && current.available ? "horizontal" : "hidden";
      if (orientation === "horizontal" && current.fits) {
        const full = measured(maximum);
        if (full.fits) fontSize = maximum;
        else {
          let low = minimum, high = maximum;
          while (high - low > .01) { const middle = (low + high) / 2; if (measured(middle).fits) low = middle; else high = middle; }
          fontSize = Math.floor(low * 100) / 100;
        }
      }
      current = measured(fontSize);
      const lines = orientation === "hidden" ? 0 : Math.min(current.lines, current.available);
      fitted = { orientation, fontSize, width: orientation === "hidden" ? 0 : current.inline, height: lines * current.lineHeight };
      budget = { width: size.width, height: size.height };
      heading.dataset.orientation = orientation; heading.dataset.lines = String(lines); heading.dataset.truncated = String(orientation === "hidden" || current.lines > lines); heading.hidden = orientation === "hidden";
      link.style.webkitLineClamp = String(Math.max(1, lines));
      heading.style.fontSize = fontSize + "px"; heading.style.width = fitted.width + "px"; heading.style.height = fitted.height + "px";
      return { ...fitted };
    }
    heading.controller = { link, ...(measure ? { layout } : {}), destroy() { destroyed = true; } };
    if (measure) Object.defineProperty(heading.controller, "layoutBudget", { get() { return budget && { ...budget }; } });
    return heading;
  }

  // The application header surface (DET-PAP-268, issue #470, stage one):
  // complete anatomy from a model. Optional actions render hidden until their
  // model entry exists; callbacks are optional until application adoption.
  const headerLockStates = new WeakMap();
  function headerBar(options = {}) {
    const document = resolveDocument(options);
    if (options.viewActions != null && !isNode(document, options.viewActions)) throw new TypeError("headerBar viewActions must be a Node");
    // REQ-PAP-359 / UT-PAP-660: reject malformed projections before adopting
    // retained controls or changing their temporary streaming lock.
    if (options.tools != null && (!Array.isArray(options.tools) || options.tools.some((tool) => !isNode(document, tool)))) {
      throw new TypeError("headerBar tools must be a Node array");
    }
    const toolsPresentation = options.toolsPresentation === undefined ? "row" : options.toolsPresentation;
    if (!["row", "inline"].includes(toolsPresentation)) throw new TypeError("headerBar toolsPresentation must be row or inline");
    if (options.chatToggle?.compactOnly !== undefined && typeof options.chatToggle.compactOnly !== "boolean") {
      throw new TypeError("headerBar chatToggle.compactOnly must be a boolean");
    }
    // REQ-PAP-210 / UT-PAP-256: action hints are the existing Icon-button API.
    // Refuse malformed hints before restoring locks or adopting retained slots.
    const actionEntries = [
      ...["clone", "createVersion", "email", "download", "print", "clearValues", "offerInStore"].map(name => options.actions?.[name]),
      ...["share", "peers", "people", "outgoingQueue", "settings", "providerKeys", "plugins", "firstOpen", "mode", "chatToggle", "designs"].map(name => options[name]),
    ];
    for (const entry of actionEntries) {
      const hint = entry?.tooltip;
      if (hint != null && hint !== true && hint !== false && (typeof hint !== "string" || !hint.trim())) {
        throw new TypeError("icon button tooltip must be nonempty text or true");
      }
    }
    const retainedTools = options.tools || [];
    // REQ-PAP-120 / UT-PAP-106: reused view actions retain configured states.
    const retainedControls = [...(options.viewActions?.querySelectorAll("button, select") || []),
      ...retainedTools.flatMap((tool) => [tool, ...tool.querySelectorAll("button, select")])];
    for (const control of retainedControls) {
      const state = headerLockStates.get(control);
      if (!state) continue;
      control.disabled = state.disabled;
      if (state.aria == null) control.removeAttribute("aria-disabled");
      else control.setAttribute("aria-disabled", state.aria);
      headerLockStates.delete(control);
    }
    const labels = options.labels || {};
    const action = (id, symbol, label, entry, badge) => {
      const text = (entry && entry.label) || label || symbol;
      const hint = entry?.tooltip;
      const hinted = hint === true || typeof hint === "string";
      const control = iconButton({ document, symbol, label: text, title: hinted ? undefined : text, tooltip: hint, onClick: entry && entry.onClick, badge });
      control.id = id;
      control.hidden = !(entry && entry.visible !== false && (entry.visible === true || entry.onClick || options.showAll));
      if (entry && (entry.disabled || entry.enabled === false)) {
        control.disabled = true;
        control.setAttribute("aria-disabled", "true");
      }
      return control;
    };
    const capCount = (value) => {
      const count = Number(value) || 0;
      if (count <= 0) return null;
      return count > 99 ? "99+" : String(count);
    };
    const libraryLabel = labels.library || labels.switchDocument || "";
    const libraryToggle = node("button", { document, id: "library-toggle", className: "brand", attributes: {
      type: "button",
      "aria-label": libraryLabel || null,
      title: libraryLabel || null,
      "aria-expanded": "false",
      "aria-controls": "sidebar",
    }, content: [
      (() => { const mark = document.createElement("img"); mark.className = "brand-mark"; mark.setAttribute("src", options.brandSrc || "/papyrus-logo.svg"); mark.setAttribute("width", "30"); mark.setAttribute("height", "30"); mark.setAttribute("alt", ""); return mark; })(),
      node("span", { document, className: "wordmark", content: ["Papyrus", node("span", { document, className: "dot", text: "." })] }),
    ] });
    if (options.onLibrary) libraryToggle.onclick = options.onLibrary;
    const docTitle = node("span", { document, id: "doc-title", content: options.title == null ? "" : String(options.title) });
    const versionBadge = options.versionBadge
      ? badge({ document, text: options.versionBadge.text, variant: options.versionBadge.variant || "outline",
          action: options.versionBadge.action ? { label: options.versionBadge.action.label, tooltip: options.versionBadge.action.tooltip, symbol: options.versionBadge.action.symbol || "check", onClick: options.versionBadge.action.onClick } : undefined })
      : node("span", { document, id: "document-version", className: "badge badge--outline" });
    versionBadge.id = "document-version";
    if (!options.versionBadge) versionBadge.hidden = true;
    const history = (id, symbol) => {
      const entry = options.history && options.history[symbol];
      const text = (entry && entry.label) || labels[symbol] || symbol;
      const control = iconButton({ document, symbol, label: text, title: text, className: "history-btn", onClick: entry && entry.onClick, attributes: { "data-material-symbol": symbol } });
      control.id = id;
      control.hidden = !(options.history && options.history.visible);
      control.disabled = !(entry && entry.enabled);
      control.setAttribute("aria-disabled", String(control.disabled));
      return control;
    };
    const exportBadgeFor = id => options.exportBadge
      ? {
          content: materialIcon({ document, symbol: "check", size: 12 }),
          color: options.exportBadge.variant === "caution" ? "caution" : "success",
          id,
        }
      : null;
    const exportOverlay = exportBadgeFor("export-state");
    const download = action("download-btn", "download", labels.download, options.actions && options.actions.download, exportOverlay);
    if (!options.exportBadge) {
      const idle = node("span", { document, id: "export-state", className: "icon-btn__badge", attributes: { "aria-hidden": "true" } });
      idle.hidden = true;
      download.appendChild(idle);
    } else {
      const manage = options.exportBadge.label || labels.download;
      if (manage) {
        download.setAttribute("aria-label", manage);
        const hint = options.actions?.download?.tooltip;
        if (hint === true) download.setAttribute("data-action-tooltip", manage);
        if (hint !== true && typeof hint !== "string") download.title = manage;
      }
    }
    const attention = capCount(options.sharing && options.sharing.attentionCount);
    const unseen = capCount(options.sharing && options.sharing.newCount);
    const communicationsOverlay = unseen
      ? { content: unseen, color: "info", id: "sharing-new-badge" }
      : null;
    const queueOverlay = attention
      ? { content: attention, color: "caution", id: "sharing-activity-badge" }
      : null;
    const queue = action(
      "outgoing-queue-button",
      "outbox",
      labels.outgoingQueue,
      {
        visible: Boolean(attention) || Boolean(options.outgoingQueue && options.outgoingQueue.visible),
        onClick: options.outgoingQueue && options.outgoingQueue.onClick,
        label: (options.outgoingQueue && options.outgoingQueue.label) || labels.outgoingQueue,
        tooltip: options.outgoingQueue?.tooltip,
      },
      queueOverlay,
    );
    const share = action("share-button", "share", labels.share, options.share || { visible: true });
    const peers = action("peers-button", "inbox", labels.communications || labels.peers, options.peers || { visible: true }, communicationsOverlay);
    const people = action("people-button", "groups", labels.people, options.people || { visible: true });
    people.appendChild(node("span", { document, id: "people-button-name", content: options.peopleName == null ? "" : String(options.peopleName) }));
    const select = (id, className, label, hidden) => {
      const element = document.createElement("select");
      element.id = id;
      if (className) element.className = className;
      if (label) { element.title = label; element.setAttribute("aria-label", label); }
      element.hidden = Boolean(hidden);
      return element;
    };
    // Option B (owner comparison, 2026-08-12): grouped menus — document
    // actions beside the title, system controls at the end. Header-internal
    // anatomy aliasing the canonical overlay declarations; graduates to a
    // public action-menu component if the grouped shape is adopted.
    const menu = (id, symbol, label, entries) => {
      if (!entries || !entries.length) return null;
      const wrap = node("span", { document, className: "header-menu-wrap" });
      const trigger = iconButton({ document, symbol, label });
      trigger.id = id;
      trigger.setAttribute("aria-haspopup", "menu");
      trigger.setAttribute("aria-expanded", "false");
      const popover = node("div", { document, className: "header-menu", attributes: { role: "menu", "aria-label": label } });
      popover.hidden = true;
      // Issue #1785: the open menu floats in the top layer beside its trigger.
      const overlay = floatingOverlay(trigger, popover, { align: "end" });
      entries.forEach((entry) => {
        const item = node("button", { document, className: "header-menu-item", attributes: { type: "button", role: "menuitem" }, content: [
          materialIcon({ document, symbol: entry.symbol, size: 18 }),
          node("span", { document, content: entry.label }),
        ] });
        item.addEventListener("click", (event) => {
          overlay.hide();
          trigger.setAttribute("aria-expanded", "false");
          if (entry.onClick) entry.onClick(event);
        });
        popover.appendChild(item);
      });
      trigger.addEventListener("click", () => {
        if (popover.hidden) overlay.show();
        else overlay.hide();
        trigger.setAttribute("aria-expanded", String(!popover.hidden));
      });
      wrap.append(trigger, popover);
      return wrap;
    };
    const documentMenu = options.documentMenu ? menu("document-actions-menu", "more_horiz", options.documentMenu.label || "Document actions", options.documentMenu.items) : null;
    const systemMenu = options.systemMenu ? menu("system-menu", "more_vert", options.systemMenu.label || "Settings", options.systemMenu.items) : null;

    const dropHint = node("div", { document, id: "drop-hint", content: [
      materialIcon({ document, symbol: "upload_file", size: 20 }),
      node("span", { document, content: labels.dropImport || "" }),
    ] });
    dropHint.hidden = !options.dropHint;
    const undoControl = history("undo-btn", "undo");
    const redoControl = history("redo-btn", "redo");
    const designControl = select("design", "", labels.design, !(options.designSelect && options.designSelect.visible));
    for (const entry of (options.designSelect && options.designSelect.options) || []) {
      const option = node('option', { document, text: entry.label });
      option.value = String(entry.value);
      if (entry.title != null) option.title = String(entry.title);
      option.hidden = entry.hidden === true;
      if (Array.isArray(entry.aliases) && entry.aliases.length) option.dataset.aliases = JSON.stringify(entry.aliases.map(String));
      if (entry.aliasFor != null) option.dataset.aliasFor = String(entry.aliasFor);
      designControl.appendChild(option);
    }
    if (options.designSelect && options.designSelect.value != null) designControl.value = String(options.designSelect.value);
    designControl.disabled = !(options.designSelect && options.designSelect.enabled);
    designControl.hidden = options.designSelect?.visible === false;
    const chatToggle = action("chat-toggle", "chat", labels.chatToggle, options.chatToggle || { visible: true });
    if (options.chatToggle?.compactOnly !== false) chatToggle.classList.add("mobile-only");
    const designsButton = action("designs-button", "palette", labels.designs || labels.design, options.designs || { visible: true });
    if (options.designs && options.designs.current) designsButton.setAttribute("aria-current", "page");
    else designsButton.removeAttribute("aria-current");
    const documentIdentity = options.workspaceIdentity ? [options.workspaceIdentity]
      : options.documentIdentityVisible === false ? [] : [docTitle, versionBadge];
    // REQ-PAP-338 / DET-PAP-333: workspace controls follow document navigation.
    // REQ-PAP-367 / DET-PAP-361 (issue #1191): with the workspace rail the
    // brand, navigation and system controls leave the Header Bar; it keeps
    // the projected workspace's own tools and the conversation toggle.
    const railMode = options.rail === true;
    let railMenu = null;
    if (options.railMenu) {
      railMenu = iconButton({ document, symbol: "menu", label: options.railMenu.label || "Workspaces", tooltip: true,
        className: ["mobile-only", "rail-menu"], onClick: options.railMenu.onClick,
        attributes: { id: "rail-menu", "aria-controls": "workspace-rail", "aria-expanded": String(Boolean(options.railMenu.expanded)) } });
      if (options.railMenu.attention) railMenu.appendChild(node("span", { document, className: "rail-menu__dot", attributes: { "aria-hidden": "true" } }));
    }
    const identity = [railMenu, options.brand === false ? null : libraryToggle, ...documentIdentity, documentMenu, options.viewActions].filter(Boolean);
    const documentActions = [
      action("clone-btn", "content_copy", labels.clone, options.actions && options.actions.clone),
      action("create-version-btn", "new_releases", labels.createVersion, options.actions && options.actions.createVersion),
      action("email-btn", "mail", labels.email, options.actions && options.actions.email),
      download,
      action("print-btn", "print", labels.print, options.actions && options.actions.print),
      // REQ-PAP-177 (issue #378): shown only while the document holds entered values.
      action("clear-values-btn", "ink_eraser", labels.clearValues, options.actions && options.actions.clearValues),
      // REQ-PAP-416 / DET-PAP-422 (issue #1697): shown only to an identity that may offer documents.
      action("offer-in-store-btn", "upload_file", labels.offerInStore || "Offer in the Store", options.actions && options.actions.offerInStore),
    ];
    // At phone width the six rarer actions share one More menu with the same
    // names, symbols, disabled states and callbacks as their buttons.
    const documentActionEntries = ["clone", "createVersion", "email", "download", "print", "clearValues", "offerInStore"].map((name, index) => ({ name, control: documentActions[index] }));
    const visibleDocumentActions = documentActionEntries.filter(({ control }) => !control.hidden);
    const overflow = options.overflowActions && visibleDocumentActions.length ? actionMenu({ document, symbol: "more_horiz",
      label: options.overflowActions.label || "More document actions", className: "headerbar__overflow",
      attributes: { id: "document-more" },
      // Issue #1191: the kept-copy state stays visible when Export is in the menu.
      badge: visibleDocumentActions.some(({ name }) => name === "download") ? exportBadgeFor("document-more-export-state") : null,
      items: visibleDocumentActions.map(({ name, control }) => ({ id: control.id, symbol: control.querySelector("svg").getAttribute("data-material-symbol"),
        label: control.getAttribute("aria-label"), disabled: control.disabled, onClick: options.actions[name].onClick,
        badge: name === "download" ? exportBadgeFor("document-more-download-state") : null })) }) : null;
    const controls = railMode ? [...documentActions.slice(0, 4), share, documentActions[6], documentActions[4], documentActions[5], overflow, chatToggle] : [
      ...documentActions.slice(0, 4),
      share,
      documentActions[6],
      documentActions[4],
      documentActions[5],
      people,
      queue,
      peers,
      action("settings-button", "more_vert", labels.settings || "Settings", options.settings),
      action("provider-keys-button", "key", labels.providerKeys, options.providerKeys || { visible: true }),
      action("agent-plugins-button", "extension", labels.plugins, options.plugins || { visible: true }),
      action("first-open-guide-button", "replay", labels.firstOpen, options.firstOpen || { visible: true }),
      select("language", "lang-select", labels.language, options.language && options.language.visible === false),
      systemMenu,
      action("mode-toggle", "dark_mode", labels.mode, options.mode || { visible: true }),
      chatToggle,
    ];
    const toolsGroup = retainedTools.length ? node("div", {
      document, className: "headerbar__tools", content: retainedTools,
      attributes: { role: "group", "aria-label": labels.tools || "Workspace tools" },
    }) : null;
    // REQ-PAP-359 / DET-PAP-268: primary workspace tools share the brand row;
    // omitted presentation retains the original secondary tools row.
    if (toolsPresentation === "inline" && toolsGroup) identity.push(toolsGroup);
    // Document identity and workspace navigation share row one; editing,
    // export and system actions remain on the trailing second row.
    const root = options.twoRow
      ? node("header", { document, className: ["headerbar", "headerbar--two-row"], content: [
          node("div", { document, className: "headerbar__row", content: identity }),
          node("div", { document, className: ["headerbar__row", "headerbar__row--actions"], content: [designsButton, designControl, undoControl, redoControl, ...controls, dropHint].filter(Boolean) }),
        ], attributes: options.attributes })
      : node("header", { document, className: "headerbar", content: [
          ...identity,
          node("div", { document, className: "headerbar__actions", content: [railMode ? null : designsButton, designControl, undoControl, redoControl, ...controls, dropHint].filter(Boolean) }),
        ], attributes: options.attributes });
    if (railMode) root.classList.add("headerbar--rail");
    if (toolsPresentation === "inline") root.classList.add("headerbar--inline-tools");
    else if (toolsGroup) root.appendChild(toolsGroup);
    // The streaming lock (DET-PAP-092) as a model state: a locked render
    // disables actions/settings, but not navigation back to the running turn
    // or the global Designs icon (REQ-PAP-333).
    // REQ-PAP-120 / UT-PAP-106: preserve the chat toggle's configured state,
    // including an explicit disabled state; never repair it in feature code.
    if (options.locked) {
      for (const control of root.querySelectorAll("button, select")) {
        // REQ-PAP-366 (issue #1185): the Library holds My current work, so it
        // stays reachable while a document is being worked on.
        // REQ-PAP-461 (issue #2204): read-only preview controls (document zoom)
        // stay enabled during an active assistant turn.
        if (control === chatToggle || control === designsButton || control === libraryToggle || control === railMenu
          || control.getAttribute("data-header-keep-enabled") != null
          || (options.workspaceIdentity && options.workspaceIdentity.contains(control))) continue;
        if (options.viewActions?.contains(control) || retainedTools.some((tool) => tool === control || tool.contains(control))) headerLockStates.set(control, {
          disabled:control.disabled, aria:control.getAttribute("aria-disabled"),
        });
        control.disabled = true;
        control.setAttribute("aria-disabled", "true");
      }
    }
    return root;
  }

  // The application footer surface (DET-PAP-267, issue #470): one status line
  // and the running-version note. The application mounts and re-renders this
  // composition; nothing mutates its descendants.
  function footerBar(options = {}) {
    const document = resolveDocument(options);
    const status = node("span", {
      document,
      id: options.statusId || "status",
      className: ["footerbar__status", options.error ? "error" : ""].filter(Boolean),
      content: [
        options.live ? node("span", { document, className: "live-dot" }) : null,
        options.status == null ? "" : String(options.status),
      ].filter((part) => part !== null),
    });
    const version = node("span", {
      document,
      id: options.versionId || "app-version",
      className: "footerbar__version",
      content: options.version == null ? null : `v${options.version}`,
    });
    version.hidden = options.version == null;
    if (options.versionLabel != null) {
      version.title = String(options.versionLabel);
      version.setAttribute("aria-label", String(options.versionLabel));
    }
    return node("footer", { document, className: "footerbar", content: [status, version], attributes: options.attributes });
  }

  function adoptStatic(options = {}) {
    const document = resolveDocument(options);
    const scope = options.root || document;
    if (typeof scope.querySelectorAll !== "function") throw new TypeError("static adoption root must support querySelectorAll");
    const report = [];
    for (const [owner, selector, tags] of STATIC_CONTRACTS) {
      const elements = Array.from(scope.querySelectorAll(selector))
        .filter((element) => !element.getAttribute("data-signal-owner"));
      for (const element of elements) {
        const tagName = String(element.tagName).toUpperCase();
        if (!tags.includes(tagName)) throw new TypeError(`${owner} static equivalent ${selector} has invalid ${element.tagName} root`);
        if (owner === "materialIcon") {
          if (element.getAttribute("aria-hidden") !== "true" || element.children.length !== 1 || String(element.children[0].tagName).toUpperCase() !== "PATH") {
            throw new TypeError("materialIcon static equivalent must be one hidden SVG path");
          }
        }
        if (owner === "switchControl" && element.type !== "checkbox") {
          throw new TypeError(`${owner} static equivalent must be a checkbox input`);
        }
        if (owner === "disclosure") {
          const children = Array.from(element.children);
          if (children[0]?.tagName !== "SUMMARY" || children[1]?.classList.contains("dialog-disclosure-body") !== true) {
            throw new TypeError("disclosure static equivalent requires summary then canonical body");
          }
        }
        if (owner === "paneSeparator") {
          if (element.getAttribute("role") !== "separator" || element.getAttribute("aria-orientation") !== "vertical") {
            throw new TypeError("paneSeparator static equivalent requires vertical separator semantics");
          }
        }
        if (owner === "dialogTitlebar") {
          const children = Array.from(element.children);
          if (!children.some((child) => child.classList.contains("dialog-titlebar-copy"))
              || !children.some((child) => child.classList.contains("dialog-close"))) {
            throw new TypeError("dialogTitlebar static equivalent requires copy and close slots");
          }
        }
        const adopted = new Set((element.getAttribute("data-signal-static") || "").split(/\s+/).filter(Boolean));
        adopted.add(owner);
        element.setAttribute("data-signal-static", Array.from(adopted).join(" "));
      }
      report.push(Object.freeze({ owner, selector, count: elements.length }));
    }
    return Object.freeze(report);
  }

  // REQ-PAP-338: graph modules are loaded before these constructors are invoked.
  function referencePreview(options) { return root.PapyrusReferenceComponents.referencePreview(options); }
  function referenceGraph(options) { return root.PapyrusReferenceComponents.referenceGraph(options); }
  function previewCollection(options) { return root.PapyrusReferenceComponents.previewCollection(options); }
  function insightPanel(options) { return root.PapyrusReferenceComponents.insightPanel(options); }
  function folderStrip(options) { return root.PapyrusReferenceComponents.folderStrip(options); }
  function previewSpace(options) { return root.PapyrusReferenceComponents.previewSpace(options); }
  function previewRegion(options) { return root.PapyrusReferenceComponents.previewRegion(options); }
  function previewMap(options) { return root.PapyrusReferenceComponents.previewMap(options); }
  function previewFooter(options) { return root.PapyrusReferenceComponents.previewFooter(options); }
  function previewOverlay(options) { return root.PapyrusReferenceComponents.previewOverlay(options); }
  function overviewNavigator(options) { return root.PapyrusReferenceComponents.overviewNavigator(options); }
  function librarySpace(options) { return root.PapyrusReferenceComponents.librarySpace(options); }
  function libraryTreeWorkspace(options) { return root.PapyrusLibraryTreeWorkspace.create(options); }
  function regionContents(options) { return root.PapyrusReferenceComponents.regionContents(options); }
  function documentView(options) { return root.PapyrusReferenceComponents.documentView(options); }
  // REQ-PAP-358 / DET-PAP-351: shared formatted hints, compact briefs and named-owner supporting bodies.
  function summaryText(options = {}) {
    const document = options.document || root.document, text = options.text ?? '';
    const presentation = options.presentation ?? 'formatted';
    if (typeof text !== 'string' || !['formatted','plain','supporting'].includes(presentation)) throw new TypeError('invalid summary text');
    const formatter = root.PapyrusMarkdown;
    const content = presentation !== 'formatted'
      ? document.createTextNode(formatter ? (presentation === 'supporting' ? formatter.summarySupportingText(document, text) : formatter.summaryPlainText(document, text)) : text)
      : formatter ? formatter.renderSummary(document, text) : document.createTextNode(text);
    return node('div', {document, className: 'summary-text summary-text--' + presentation, content});
  }

  // REQ-PAP-019 / DET-PAP-016 (issue #934): the quiet line under a dialog
  // reply that states the turn's outcome. A note, never a control.
  function turnNote(options = {}) {
    const document = resolveDocument(options);
    if (typeof options.text !== "string" || !options.text) throw new TypeError("turnNote text is required");
    return node("p", { document, className: ["chat-turn-note", ...classes(options.className)], attributes: { role: "note", ...(options.attributes || {}) }, content: [
      materialIcon({ document, symbol: "info", size: 16 }),
      node("span", { document, content: options.text }),
    ] });
  }

  // REQ-PAP-460 / DET-PAP-483 (issue #2202): compact commented-passage reference
  // block shown at the top of a user message bubble; clickable when anchored.
  function commentReference(options = {}) {
    const document = resolveDocument(options);
    const quote = options.quote == null ? "" : String(options.quote);
    const meta = options.meta == null ? "" : String(options.meta);
    if (!quote && !meta) throw new TypeError("commentReference requires quote or meta");
    const interactive = typeof options.onClick === "function";
    const body = node("span", {
      document,
      className: "msg-comment-ref__body",
      content: [
        meta ? node("span", { document, className: "msg-comment-ref__meta", text: meta }) : null,
        quote ? node("span", { document, className: "msg-comment-ref__quote", text: quote }) : null,
      ].filter(Boolean),
    });
    return node(interactive ? "button" : "div", {
      document,
      className: ["msg-comment-ref", ...classes(options.className)],
      attributes: {
        ...(interactive ? { type: "button" } : {}),
        ...(options.label ? { "aria-label": options.label } : {}),
        ...(options.attributes || {}),
      },
      content: [
        materialIcon({ document, symbol: "comment", size: 16, className: "msg-comment-ref__icon" }),
        body,
      ],
      on: interactive ? { click: options.onClick } : undefined,
    });
  }

  const publicSignal = {
    node,
    button,
    materialIcon,
    iconButton,
    actionMenu,
    floatingAction,
    badge,
    tooltip,
    editableLabel,
    fingerprint,
    snackbar,
    banner,
    progress,
    field,
    fieldGroup,
    switchControl,
    colorPicker,
    card,
    summaryText,
    turnNote,
    contextLane,
    factsGrid,
    statBar,
    codeBlock,
    list,
    listItem,
    listSection,
    listTile,
    listEmpty,
    workspaceSwitcher,
    navigationRail,
    skillPicker,
    commentCompose,
    commentReference,
    reviewPane,
    composer,
    chatPane,
    questionPrompt,
    modelPicker,
    folderMark,
    folderCreate,
    folderPicker,
    headerBar,
    pageHeader,
    navigationHeading,
    footerBar,
    actionGroup,
    dialogTitlebar,
    dialogBody,
    dialogToolbar,
    dialogConfirmation,
    dialogShell,
    dialogSplitView,
    disclosure,
    floatingPanel,
    spotlight,
    inlineEditable,
    scrollRegion,
    timeline,
    timelineRow,
    versionTimeline,
    paneSeparator,
    previewSurface,
    referencePreview, referenceGraph, previewCollection, insightPanel, folderStrip, previewSpace, previewRegion, previewMap, previewFooter, previewOverlay, overviewNavigator, librarySpace, libraryTreeWorkspace, regionContents, documentView,
    adoptStatic,
  };
  Object.defineProperty(publicSignal, "materialIconSymbols", {
    value: MATERIAL_ICON_SYMBOLS,
    enumerable: false,
    writable: false,
    configurable: false,
  });
  // Issue #1785: shared by the Select controller (select-control.js); not
  // components of their own, so they stay out of the inventory's key list.
  for (const [name, value] of [["floatingOverlay", floatingOverlay], ["overlayPlacement", overlayPlacement]]) {
    Object.defineProperty(publicSignal, name, { value, enumerable: false, writable: false, configurable: false });
  }
  root.PapyrusSignal = Object.freeze(publicSignal);
}(typeof window === "undefined" ? globalThis : window));
