"""Shared Spanish and English mail retrieval corpus."""

PASSAGES = [
    ("invoice", "es", "Factura del servicio de mantenimiento. El saldo vence el viernes y se abona por transferencia."),
    ("meeting", "en", "The design team moved the planning video call to Thursday. Please confirm whether you can attend."),
    ("tender", "es", "El ayuntamiento publica el pliego de licitación para la reforma de la biblioteca pública."),
    ("support", "en", "I cannot sign into my account after changing the password. The website returns an authentication error."),
    ("delivery", "es", "Tu pedido salió del almacén. Aquí tienes el código de seguimiento para consultar la entrega."),
    ("quote", "en", "Attached is our renovation quote with estimated labor and material costs. The offer is valid for one month."),
    ("security", "es", "Se ha detectado un acceso desde un dispositivo desconocido. Revoca las sesiones y habilita la verificación en dos pasos."),
    ("cancellation", "en", "Please cancel our annual subscription before it automatically renews. Confirm that there will be no further charges."),
    ("warranty", "es", "La cafetera dejó de funcionar durante el periodo de garantía. Solicito su reparación o sustitución."),
    ("minutes", "en", "Here are the approved minutes of the board meeting with the decisions, votes and agreed follow-up actions."),
    ("interview", "es", "Queremos invitarte a una entrevista para el puesto de desarrollador. Elige un horario para hablar con la responsable de selección."),
    ("survey", "en", "Please complete this short staff survey about job satisfaction. The responses are anonymous and close next week."),
    ("refund", "es", "Hemos aprobado la devolución: el abono se aplicará a la tarjeta con la que pagaste la compra."),
    ("holiday", "en", "I am requesting annual leave for the first week of August and have arranged cover while I am away."),
    ("appointment", "es", "Recordatorio de tu cita con el dentista. Por favor, avisa si necesitas cambiar el día."),
    ("backup", "en", "The overnight database backup failed. The storage disk is full and the last usable snapshot is from Monday."),
    ("newsletter", "es", "Boletín mensual con novedades, reseñas de libros y enlaces a los artículos más leídos."),
    ("flight", "en", "Your return flight has been rescheduled and your boarding pass now shows an evening departure from terminal two."),
]
QUERIES = [
    ("q1", "en", "Bills that I still need to pay by bank transfer", "invoice"),
    ("q2", "es", "Confirmar asistencia a la videollamada de planificación del equipo", "meeting"),
    ("q3", "en", "Public procurement documents for a city library construction bid", "tender"),
    ("q4", "es", "Problemas para iniciar sesión después de restablecer la contraseña", "support"),
    ("q5", "en", "Track the arrival of my shipped purchase", "delivery"),
    ("q6", "es", "Presupuesto estimado de mano de obra y materiales para la reforma", "quote"),
    ("q7", "es", "Cuándo vence el pago del mantenimiento", "invoice"),
    ("q8", "en", "When will the team's video meeting take place?", "meeting"),
    ("q9", "en", "Someone signed in on an unfamiliar device and I need to protect the account", "security"),
    ("q10", "es", "Dar de baja la suscripción para evitar el siguiente cargo", "cancellation"),
    ("q11", "en", "Repair or replacement of a broken coffee machine under the guarantee", "warranty"),
    ("q12", "es", "Acta aprobada con las votaciones y acuerdos del consejo", "minutes"),
    ("q13", "en", "Choose a time to talk to a recruiter about a software job", "interview"),
    ("q14", "es", "Formulario anónimo sobre satisfacción de los empleados", "survey"),
    ("q15", "en", "Has the approved refund gone back to the payment card?", "refund"),
    ("q16", "es", "Pedir vacaciones en verano y dejar a alguien a cargo", "holiday"),
    ("q17", "en", "Change the date of the dental check-up", "appointment"),
    ("q18", "es", "La copia de seguridad de la base de datos se quedó sin espacio", "backup"),
    ("q19", "en", "Monthly digest with book reviews and popular articles", "newsletter"),
    ("q20", "es", "El vuelo de vuelta sale por la tarde desde otra terminal", "flight"),
    ("q21", "es", "Cuándo llegará el paquete y cómo se rastrea", "delivery"),
    ("q22", "en", "Stop payment and cancel the automatic renewal of the annual plan", "cancellation"),
    ("q23", "es", "Cancelar o cambiar mi próxima cita dental", "appointment"),
    ("q24", "en", "Find the most recent usable snapshot after the disk filled up", "backup"),
]


def encode_cases(encode):
    cases = []
    for identifier, language, text, *expected in [*PASSAGES, *QUERIES]:
        encoding = encode(text, bool(expected))
        cases.append({
            "Id": identifier, "Language": language, "Query": bool(expected),
            "Expected": expected[0] if expected else None, "Text": text,
            "Ids": encoding.ids, "Mask": encoding.attention_mask,
        })
    return cases
